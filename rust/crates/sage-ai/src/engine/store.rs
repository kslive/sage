//! [`EngineStore`]: the global engine choice («На Mac | DeepSeek | GLM», decision 7), per-provider
//! keys (kit-secrets, Sage accounts `sage.deepseek.key` / `sage.glm.key`) and models, «Думать дольше»,
//! readiness. Ports the cloud half of Ember 2.0 (`ember-app/src/ui/settings/cloud.rs` save/delete/
//! refresh, `kit_cloud::CloudClient::validate_key` with GLM region auto-detect) onto Sage's keys.
//!
//! Persistence (specs/03 §6.7): `sage.ai.engine` is written only by a user action ([`EngineStore::select`],
//! saving a key); reading never writes. Everything else goes through `sage_core::settings`, whose key
//! notifications keep the snapshot fresh whoever writes (onboarding, Settings, this store).
//!
//! Threads: `snapshot`/`select`/`set_*` are cheap (defaults reads + cached state) and fine on main;
//! [`EngineStore::set_key`] and [`EngineResolver::resolve`] block on the network → workers.
//! Subscribers run on the thread that caused the change.

use std::sync::{Arc, Mutex, MutexGuard, Weak};

use kit_cloud::{ClientError, CloudClient, CloudCredential, CloudProvider, CloudRegion};
use kit_platform::http::CancelToken;
use kit_platform::prefs::Defaults;
use sage_core::keys;
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, GLM_KEY_ACCOUNT, Secrets};
use sage_core::settings::{self, SettingsOn};

use super::{
    AiEngine, CloudEngineState, Effective, EngineRef, EngineResolver, EngineSnapshot, LocalEngineState, ResolvedEngine,
    selected_engine,
};
use crate::error::AgentError;
use crate::Subscription;
use crate::models::{ModelState, ModelsService, Subscribers, catalog};

/// Dependencies of the store (the app passes `prefs::standard()`, `sage_core::secrets::shared()`,
/// a `CloudClient` honouring `SAGE_CLOUD_BASE`, and the app's [`ModelsService`]).
#[derive(Clone)]
pub struct EngineConfig {
    pub defaults: &'static Defaults,
    pub secrets: Secrets<'static>,
    pub client: CloudClient,
    pub models: ModelsService,
}

/// Result of a saved key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    pub region: CloudRegion,
    /// Models listed with the key (GLM: chat models only).
    pub models: Vec<String>,
    /// Model now stored for the provider.
    pub model: String,
}

/// «sk-••••••••3f2a»: the prefix up to the first `-` (if short), bullets, the last 4 characters; keys
/// shorter than 12 characters show bullets only.
fn key_hint(key: &str) -> String {
    const BULLETS: &str = "••••••••";
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 12 {
        return BULLETS.to_owned();
    }
    let prefix: String = match key.find('-') {
        Some(i) if i <= 4 => key[..=i].to_owned(),
        _ => String::new(),
    };
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}{BULLETS}{tail}")
}

/// Session cache of one provider (never persisted).
#[derive(Default)]
struct CloudCache {
    /// Masked key («sk-••••••••3f2a»); `Some` = a key is stored.
    key_hint: Option<String>,
    models: Vec<String>,
    checking: bool,
    list_error: Option<String>,
}

#[derive(Default)]
struct St {
    deepseek: CloudCache,
    glm: CloudCache,
    last: Option<EngineSnapshot>,
}

impl St {
    fn of(&mut self, p: CloudProvider) -> &mut CloudCache {
        match p {
            CloudProvider::DeepSeek => &mut self.deepseek,
            CloudProvider::Glm => &mut self.glm,
        }
    }
}

struct Inner {
    cfg: EngineConfig,
    st: Mutex<St>,
    subs: Arc<Subscribers<EngineSnapshot>>,
    /// Settings-key and models subscriptions (hold `Weak<Inner>`, dropped with the store).
    watchers: Mutex<Vec<WatchGuard>>,
}

enum WatchGuard {
    Settings(#[allow(dead_code)] settings::Subscription),
    Models(#[allow(dead_code)] Subscription),
}

/// Single source of truth for the engine switcher. `Clone + Send + Sync` handle.
#[derive(Clone)]
pub struct EngineStore {
    inner: Arc<Inner>,
}

/// Secret-store account of `p`'s key.
fn account(p: CloudProvider) -> &'static str {
    match p {
        CloudProvider::DeepSeek => DEEPSEEK_KEY_ACCOUNT,
        CloudProvider::Glm => GLM_KEY_ACCOUNT,
    }
}

impl EngineStore {
    /// Reads the stored keys once (secret files; 1.x keychain migration in prod) — call at startup.
    pub fn new(cfg: EngineConfig) -> EngineStore {
        let mut st = St::default();
        for p in CloudProvider::ALL {
            st.of(p).key_hint = cfg.secrets.non_empty(account(p)).map(|k| key_hint(&k));
        }
        let store = EngineStore {
            inner: Arc::new(Inner { cfg, st: Mutex::new(st), subs: Subscribers::new(), watchers: Mutex::new(Vec::new()) }),
        };
        store.watch();
        store.inner.lock().last = Some(store.compute());
        store
    }

    fn watch(&self) {
        let mut guards = Vec::new();
        for key in [
            keys::AI_ENGINE,
            keys::MODEL_LLM,
            keys::DEEPSEEK_MODEL,
            keys::GLM_MODEL,
            keys::GLM_REGION,
            keys::AI_THINK_LONGER,
            keys::ONBOARDED,
        ] {
            let weak = Arc::downgrade(&self.inner);
            guards.push(WatchGuard::Settings(settings::subscribe(key, Arc::new(move || notify_weak(&weak)))));
        }
        let weak = Arc::downgrade(&self.inner);
        guards.push(WatchGuard::Models(self.inner.cfg.models.subscribe(Arc::new(move |_, _| notify_weak(&weak)))));
        *self.inner.watchers.lock().unwrap_or_else(|e| e.into_inner()) = guards;
    }

    fn settings(&self) -> SettingsOn<'static> {
        SettingsOn::new(self.inner.cfg.defaults)
    }

    pub fn models(&self) -> &ModelsService {
        &self.inner.cfg.models
    }

    /// Current state (cheap: defaults reads + cached key/model state).
    pub fn snapshot(&self) -> EngineSnapshot {
        self.compute()
    }

    fn compute(&self) -> EngineSnapshot {
        compute(&self.inner)
    }

    /// Switches the engine (user action → writes `sage.ai.engine`); applies to the NEXT request.
    pub fn select(&self, e: AiEngine) {
        self.settings().set_ai_engine(e.id());
    }

    /// Selects the local model (`sage.model.llm`). Downloading is the caller's explicit action.
    pub fn set_local_model(&self, id: &str) {
        if self.inner.cfg.models.spec(id).is_some() {
            self.settings().set_llm_model(id);
        }
    }

    /// Stores `p`'s model id (`""` = auto).
    pub fn set_cloud_model(&self, p: CloudProvider, id: &str) {
        match p {
            CloudProvider::DeepSeek => self.settings().set_deepseek_model(id),
            CloudProvider::Glm => self.settings().set_glm_model(id),
        }
    }

    /// «Думать дольше».
    pub fn set_think_longer(&self, on: bool) {
        self.settings().set_think_longer(on);
    }

    /// «Проверить и сохранить» (blocking; run on a worker): lists models with `key` (GLM: Z.ai, then
    /// BigModel China — the region that accepts it is stored), and only then stores the key, the
    /// model (kept if still listed, else the fast default) and selects `p` (Ember: saving a key makes
    /// that provider the engine). A rejected or unreachable key changes nothing.
    pub fn set_key(&self, p: CloudProvider, key: &str, cancel: &CancelToken) -> Result<KeyInfo, ClientError> {
        let key = key.trim();
        self.set_checking(p, true);
        let res = self.inner.cfg.client.validate_key(p, key, cancel);
        let out = match res {
            Ok((region, models)) => {
                if !self.inner.cfg.secrets.set(key, account(p)) {
                    self.set_checking(p, false);
                    return Err(ClientError::Transport("The key could not be saved.".into()));
                }
                let s = self.settings();
                let stored = self.stored_model(p);
                let model = stored
                    .filter(|m| models.contains(m))
                    .or_else(|| kit_cloud::pick_model(&models, None, true))
                    .unwrap_or_default();
                {
                    let mut st = self.inner.lock();
                    let c = st.of(p);
                    c.key_hint = Some(key_hint(key));
                    c.models = models.clone();
                    c.list_error = None;
                    c.checking = false;
                }
                if p == CloudProvider::Glm {
                    s.set_glm_region(region.raw_value());
                }
                self.set_cloud_model(p, &model);
                self.select(AiEngine::from_cloud(p));
                Ok(KeyInfo { region, models, model })
            }
            Err(e) => {
                self.set_checking(p, false);
                Err(e)
            }
        };
        self.notify();
        out
    }

    /// «Удалить ключ»: deletes the secret (tombstone) and forgets the provider's model and region
    /// (1.1.0 `deleteDeepseekKey` clears `sage.deepseek.model`). The engine choice stays: a selected
    /// provider becomes `NeedsKey`, never silently another engine.
    pub fn remove_key(&self, p: CloudProvider) {
        self.inner.cfg.secrets.delete(account(p));
        {
            let mut st = self.inner.lock();
            *st.of(p) = CloudCache::default();
        }
        let s = self.settings();
        match p {
            CloudProvider::DeepSeek => s.set_deepseek_model(""),
            CloudProvider::Glm => {
                s.set_glm_model("");
                s.set_glm_region(CloudRegion::Global.raw_value());
            }
        }
        self.notify();
    }

    /// Re-lists `p`'s models with the stored key on a worker (Settings / popover open). No-op without a
    /// key or while a check runs.
    pub fn refresh_models(&self, p: CloudProvider) {
        {
            let mut st = self.inner.lock();
            let c = st.of(p);
            if c.key_hint.is_none() || c.checking {
                return;
            }
            c.checking = true;
        }
        self.notify();
        let this = self.clone();
        std::thread::Builder::new()
            .name("sage-engine-models".into())
            .spawn(move || match this.credential(p) {
                Some(cred) => {
                    let _ = this.list_models(&cred, &CancelToken::new());
                }
                None => this.set_checking(p, false),
            })
            .expect("spawn model listing thread");
    }

    /// Lists the models of `cred.provider` and caches them (blocking).
    fn list_models(&self, cred: &CloudCredential, cancel: &CancelToken) -> Result<Vec<String>, ClientError> {
        let p = cred.provider;
        self.inner.lock().of(p).checking = true;
        let res = self.inner.cfg.client.list_models(cred, cancel);
        {
            let mut st = self.inner.lock();
            let c = st.of(p);
            c.checking = false;
            match &res {
                Ok(models) => {
                    c.models = models.clone();
                    c.list_error = None;
                }
                Err(ClientError::Cancelled) => {}
                Err(e) => c.list_error = Some(e.to_string()),
            }
        }
        self.notify();
        res
    }

    fn credential(&self, p: CloudProvider) -> Option<CloudCredential> {
        let key = self.inner.cfg.secrets.non_empty(account(p))?;
        let region = match p {
            CloudProvider::DeepSeek => CloudRegion::Global,
            CloudProvider::Glm => CloudRegion::from_raw(&self.settings().glm_region()),
        };
        Some(CloudCredential { provider: p, key, region })
    }

    fn stored_model(&self, p: CloudProvider) -> Option<String> {
        let s = self.settings();
        let m = match p {
            CloudProvider::DeepSeek => s.deepseek_model(),
            CloudProvider::Glm => s.glm_model(),
        };
        (!m.is_empty()).then_some(m)
    }

    fn set_checking(&self, p: CloudProvider, on: bool) {
        self.inner.lock().of(p).checking = on;
        self.notify();
    }

    /// `f(snapshot)` after every change (selection, keys, models, downloads).
    pub fn subscribe(&self, f: Arc<dyn Fn(&EngineSnapshot) + Send + Sync>) -> Subscription {
        self.inner.subs.add(f)
    }

    fn notify(&self) {
        notify(&self.inner);
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn notify_weak(weak: &Weak<Inner>) {
    if let Some(inner) = weak.upgrade() {
        notify(&inner);
    }
}

/// Recomputes and emits when the snapshot changed.
fn notify(inner: &Arc<Inner>) {
    let snap = compute(inner);
    {
        let mut st = inner.lock();
        if st.last.as_ref() == Some(&snap) {
            return;
        }
        st.last = Some(snap.clone());
    }
    inner.subs.emit(&snap);
}

fn compute(inner: &Inner) -> EngineSnapshot {
    let s = SettingsOn::new(inner.cfg.defaults);
    let models = &inner.cfg.models;
    let (deepseek, glm) = {
        let st = inner.lock();
        let cloud = |p: CloudProvider, c: &CloudCache, model: String, region: CloudRegion| CloudEngineState {
            provider: p,
            has_key: c.key_hint.is_some(),
            key_hint: c.key_hint.clone(),
            model: (!model.is_empty()).then_some(model),
            models: c.models.clone(),
            checking: c.checking,
            region,
            list_error: c.list_error.clone(),
        };
        (
            cloud(CloudProvider::DeepSeek, &st.deepseek, s.deepseek_model(), CloudRegion::Global),
            cloud(CloudProvider::Glm, &st.glm, s.glm_model(), CloudRegion::from_raw(&s.glm_region())),
        )
    };
    let (selected, implicit) = selected_engine(s.ai_engine().as_deref(), deepseek.has_key, &s.deepseek_model());
    let spec = local_spec(&s, models);
    let state = models.state(spec.id);
    let installed_ids: Vec<&'static str> = models.installed().iter().map(|m| m.id).collect();
    let local = LocalEngineState {
        model_id: spec.id,
        display: spec.name,
        installed: state.is_installed(),
        downloading: match state {
            ModelState::Downloading { done, total } => Some((done, total)),
            _ => None,
        },
        state,
        installed_ids,
    };
    let anything = !local.installed_ids.is_empty() || deepseek.has_key || glm.has_key || local.state.is_busy();
    let effective = match selected.cloud() {
        None if local.installed => Effective::Ready(EngineRef::new(AiEngine::Local, spec.id, spec.name)),
        None if anything => Effective::NeedsDownload(spec.id.to_owned()),
        Some(p) => {
            let c = if p == CloudProvider::DeepSeek { &deepseek } else { &glm };
            if c.has_key {
                let m = c.effective_model().unwrap_or_default();
                Effective::Ready(EngineRef::new(selected, &m, &m))
            } else if anything {
                Effective::NeedsKey(p)
            } else {
                Effective::None
            }
        }
        None => Effective::None,
    };
    EngineSnapshot {
        selected,
        selected_implicitly: implicit,
        effective,
        local,
        deepseek,
        glm,
        think_longer: s.think_longer(),
    }
}

/// `list_models` failure → the agent's typed error (same classes as the chat path: GLM 429 + 1113 is
/// quota, 5xx is the provider's side).
fn agent_error(p: CloudProvider, e: &ClientError) -> AgentError {
    match e {
        ClientError::Cancelled => AgentError::Cancelled,
        ClientError::Http(status, body) => crate::provider::cloud::map_error(p, kit_cloud::classify_error(*status, body, None)),
        ClientError::Transport(_) => AgentError::CloudUnreachable(p),
        ClientError::Decode(_) | ClientError::EmptyResponse | ClientError::IncompleteResponse(_) | ClientError::OutputTokenLimit => {
            AgentError::CloudServer(p)
        }
    }
}

impl EngineResolver for EngineStore {
    fn resolve(&self, cancel: &CancelToken) -> Result<ResolvedEngine, AgentError> {
        let snap = self.compute();
        match snap.effective {
            Effective::None => return Err(AgentError::NoModel),
            Effective::NeedsKey(p) => return Err(AgentError::NeedsKey(p)),
            Effective::NeedsDownload(id) => return Err(AgentError::ModelNotDownloaded(id)),
            Effective::Ready(_) => {}
        }
        let Some(p) = snap.selected.cloud() else { return self.resolve_local() };
        let cred = self.credential(p).ok_or(AgentError::NeedsKey(p))?;
        let model = match snap.cloud(p).effective_model() {
            Some(m) => m,
            None => {
                let models = self.list_models(&cred, cancel).map_err(|e| agent_error(p, &e))?;
                kit_cloud::pick_model(&models, None, true)
                    .ok_or_else(|| AgentError::Internal(format!("{} lists no chat models", p.display_name())))?
            }
        };
        Ok(ResolvedEngine::Cloud { cred, model, think_longer: snap.think_longer })
    }

    fn resolve_local(&self) -> Result<ResolvedEngine, AgentError> {
        let spec = local_spec(&self.settings(), &self.inner.cfg.models);
        let dir = self.inner.cfg.models.model_dir(spec.id).ok_or_else(|| AgentError::ModelNotDownloaded(spec.id.to_owned()))?;
        Ok(ResolvedEngine::Local { spec, dir })
    }
}

/// The selected local model: `sage.model.llm` (1.x / 2.0 defaults per `SettingsOn::llm_model`); an id
/// that is not in the catalog (e.g. a model removed since) reads as the 2.0 default.
fn local_spec(s: &SettingsOn<'_>, models: &ModelsService) -> &'static crate::models::ModelSpec {
    models
        .spec(&s.llm_model())
        .or_else(|| catalog::spec(catalog::DEFAULT_ID))
        .expect("the catalog contains its default model")
}
