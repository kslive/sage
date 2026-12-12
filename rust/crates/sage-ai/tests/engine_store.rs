//! `sage_ai::engine::EngineStore` (W10 acceptance): `sage.ai.engine` resolution with 1.1.0 semantics and
//! never written on first launch, cloud without a key = `NeedsKey` (never silently another engine),
//! key validate/store/remove with GLM region auto-detect (kit-cloud mock server), a switch applies to
//! the next request, «Ответить локально», «Думать дольше», change callbacks.
//!
//! `kit_secrets::SecretStore` needs `&'static Defaults`, so the tests share one scratch suite + one
//! store and run one at a time (`LOCK`), each starting from a clean state.

use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use kit_cloud::mock::{MockScript, MockServer};
use kit_cloud::{CloudProvider, CloudRegion};
use kit_platform::http::CancelToken;
use kit_secrets::{SecretStore, SystemKeychain};
use sage_ai::AgentError;
use sage_ai::engine::{AiEngine, Effective, EngineConfig, EngineResolver, EngineSnapshot, EngineStore, ResolvedEngine};
use sage_ai::models::{ModelsConfig, ModelsService, catalog};
use sage_core::keys;
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, GLM_KEY_ACCOUNT, Secrets};
use sage_core::test_support::{ScratchSuite, clear_suite, install_identity};

static SUITE: LazyLock<ScratchSuite> = LazyLock::new(|| {
    install_identity();
    ScratchSuite::new("engines")
});
static STORE: LazyLock<SecretStore> = LazyLock::new(|| {
    let id = install_identity();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sage-engines-secrets-{}", std::process::id()));
    SecretStore::new(sage_core::secrets::config_for(id, dir), SUITE.defaults(), Box::new(SystemKeychain))
});
static LOCK: Mutex<()> = Mutex::new(());

struct Env {
    _guard: MutexGuard<'static, ()>,
    root: tempfile::TempDir,
    mock: MockServer,
}

impl Env {
    fn new() -> Env {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        sage_core::localization::set_language(sage_core::localization::AppLanguage::Ru);
        clear_suite(SUITE.name(), SUITE.defaults());
        let s = secrets();
        s.delete(DEEPSEEK_KEY_ACCOUNT);
        s.delete(GLM_KEY_ACCOUNT);
        clear_suite(SUITE.name(), SUITE.defaults()); // tombstones of the deletes above
        Env { _guard: guard, root: tempfile::tempdir().unwrap(), mock: MockServer::start(MockScript::default()).unwrap() }
    }

    fn store(&self) -> EngineStore {
        EngineStore::new(EngineConfig {
            defaults: SUITE.defaults(),
            secrets: secrets(),
            client: self.mock.client(),
            models: ModelsService::new(ModelsConfig::new(self.root.path())),
        })
    }

    /// A Swift 1.x HubApi snapshot of a Qwen3 model (installed by the parity rule).
    fn install_1x(&self, id: &str) {
        let dir = kit_llm::hub::model_dir(self.root.path(), catalog::spec(id).unwrap().repo);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        std::fs::write(dir.join("model.safetensors"), "w").unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let s = secrets();
        s.delete(DEEPSEEK_KEY_ACCOUNT);
        s.delete(GLM_KEY_ACCOUNT);
        clear_suite(SUITE.name(), SUITE.defaults());
    }
}

fn secrets() -> Secrets<'static> {
    Secrets(&STORE)
}

fn d() -> &'static kit_platform::prefs::Defaults {
    SUITE.defaults()
}

fn resolve(store: &EngineStore) -> Result<ResolvedEngine, AgentError> {
    store.resolve(&CancelToken::new())
}

#[test]
fn first_launch_resolves_local_and_never_writes_the_engine() {
    let env = Env::new();
    let store = env.store();
    let snap = store.snapshot();
    assert_eq!((snap.selected, snap.selected_implicitly), (AiEngine::Local, true));
    assert_eq!(snap.effective, Effective::None, "no key, nothing downloaded → setup card");
    assert_eq!(resolve(&store), Err(AgentError::NoModel));
    assert_eq!(snap.local.model_id, catalog::DEFAULT_ID, "fresh 2.0 install default");
    assert_eq!(d().string(keys::AI_ENGINE), None, "reading never writes sage.ai.engine");
    assert_eq!(d().string(keys::MODEL_LLM), None);
}

/// 1.1.0 `cloudAIActive`: DeepSeek iff key + non-empty `sage.deepseek.model`.
#[test]
fn absent_engine_follows_1x_semantics() {
    let env = Env::new();
    d().set_bool(keys::ONBOARDED, true);
    env.install_1x("qwen3-8b-dwq");
    d().set_string(keys::MODEL_LLM, "qwen3-8b-dwq");
    secrets().set("sk-1x-user-key-0001", DEEPSEEK_KEY_ACCOUNT);

    // Key but no model → local (1.1.0 needed both).
    let store = env.store();
    let snap = store.snapshot();
    assert_eq!((snap.selected, snap.selected_implicitly), (AiEngine::Local, true));
    match resolve(&store).unwrap() {
        ResolvedEngine::Local { spec, dir } => {
            assert_eq!(spec.id, "qwen3-8b-dwq");
            assert!(dir.ends_with("mlx-community/Qwen3-8B-4bit-DWQ"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(snap.label(), "На Mac · Qwen3 8B DWQ");

    // Key + model → DeepSeek with the stored model, still nothing written.
    d().set_string(keys::DEEPSEEK_MODEL, "deepseek-v4-pro");
    let snap = store.snapshot();
    assert_eq!((snap.selected, snap.selected_implicitly), (AiEngine::DeepSeek, true));
    assert_eq!(snap.label(), "DeepSeek · deepseek-v4-pro");
    assert_eq!(snap.deepseek.key_hint.as_deref(), Some("sk-••••••••0001"));
    match resolve(&store).unwrap() {
        ResolvedEngine::Cloud { cred, model, think_longer } => {
            assert_eq!((cred.provider, cred.key.as_str(), cred.region), (CloudProvider::DeepSeek, "sk-1x-user-key-0001", CloudRegion::Global));
            assert_eq!(model, "deepseek-v4-pro");
            assert!(!think_longer);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(d().string(keys::AI_ENGINE), None);
    assert!(env.mock.requests().is_empty(), "a stored model needs no network");

    // An onboarded 1.x user without a stored model ran qwen3-4b-2507.
    d().remove(keys::MODEL_LLM);
    d().remove(keys::DEEPSEEK_MODEL);
    let snap = store.snapshot();
    assert_eq!(snap.local.model_id, catalog::SWIFT_DEFAULT_ID);
    assert_eq!(snap.effective, Effective::NeedsDownload(catalog::SWIFT_DEFAULT_ID.into()), "key exists → not None");
}

#[test]
fn selected_cloud_without_key_is_needs_key_never_another_engine() {
    let env = Env::new();
    env.install_1x("qwen3-8b-dwq");
    d().set_string(keys::MODEL_LLM, "qwen3-8b-dwq");
    secrets().set("sk-deepseek-key-0002", DEEPSEEK_KEY_ACCOUNT);
    let store = env.store();
    store.select(AiEngine::Glm);
    assert_eq!(d().string(keys::AI_ENGINE).as_deref(), Some("glm"), "a user switch writes");
    let snap = store.snapshot();
    assert_eq!(snap.effective, Effective::NeedsKey(CloudProvider::Glm));
    assert!(!snap.is_ready(AiEngine::Glm) && snap.is_ready(AiEngine::DeepSeek) && snap.is_ready(AiEngine::Local));
    assert_eq!(resolve(&store), Err(AgentError::NeedsKey(CloudProvider::Glm)));
    // «Ответить локально» still works explicitly.
    assert!(matches!(store.resolve_local(), Ok(ResolvedEngine::Local { .. })));

    store.select(AiEngine::Local);
    d().set_string(keys::MODEL_LLM, "qwen3.5-9b");
    assert_eq!(store.snapshot().effective, Effective::NeedsDownload("qwen3.5-9b".into()));
    assert_eq!(resolve(&store), Err(AgentError::ModelNotDownloaded("qwen3.5-9b".into())));
    assert_eq!(store.resolve_local(), Err(AgentError::ModelNotDownloaded("qwen3.5-9b".into())));
}

#[test]
fn deepseek_key_validate_store_select_and_remove() {
    let env = Env::new();
    let store = env.store();
    let info = store.set_key(CloudProvider::DeepSeek, "  sk-good-key-12345  ", &CancelToken::new()).unwrap();
    assert_eq!(info.region, CloudRegion::Global);
    assert_eq!(info.models, ["deepseek-flash", "deepseek-v4-pro"]);
    assert_eq!(info.model, "deepseek-flash", "fast non-thinking default");
    assert_eq!(secrets().get(DEEPSEEK_KEY_ACCOUNT).as_deref(), Some("sk-good-key-12345"), "trimmed key stored");
    assert_eq!(d().string(keys::DEEPSEEK_MODEL).as_deref(), Some("deepseek-flash"));
    assert_eq!(d().string(keys::AI_ENGINE).as_deref(), Some("deepseek"), "saving a key selects it");
    let snap = store.snapshot();
    assert_eq!(snap.effective, Effective::Ready(sage_ai::EngineRef {
        engine: AiEngine::DeepSeek,
        model: "deepseek-flash".into(),
        display: "DeepSeek · deepseek-flash".into(),
    }));
    assert_eq!(snap.deepseek.models, ["deepseek-flash", "deepseek-v4-pro"]);
    assert!(!snap.deepseek.checking);
    assert!(snap.think_longer_available());
    use sage_ai::engine::cloud_model_subtitle;
    assert_eq!(cloud_model_subtitle(&snap.deepseek, "deepseek-flash"), "Быстрая · по умолчанию");
    assert_eq!(cloud_model_subtitle(&snap.deepseek, "deepseek-v4-pro"), "Умнее, но медленнее");

    // A key that lists models with a model choice the user made keeps that choice.
    store.set_cloud_model(CloudProvider::DeepSeek, "deepseek-v4-pro");
    let info = store.set_key(CloudProvider::DeepSeek, "sk-good-key-67890", &CancelToken::new()).unwrap();
    assert_eq!(info.model, "deepseek-v4-pro");

    // Rejected key: nothing stored or switched.
    store.select(AiEngine::Local);
    let err = store.set_key(CloudProvider::DeepSeek, "bad-key", &CancelToken::new()).unwrap_err();
    assert!(err.is_auth(), "{err:?}");
    assert_eq!(secrets().get(DEEPSEEK_KEY_ACCOUNT).as_deref(), Some("sk-good-key-67890"));
    assert_eq!(d().string(keys::AI_ENGINE).as_deref(), Some("local"));

    store.select(AiEngine::DeepSeek);
    store.remove_key(CloudProvider::DeepSeek);
    assert_eq!(secrets().get(DEEPSEEK_KEY_ACCOUNT), None);
    assert_eq!(d().string(keys::DEEPSEEK_MODEL).as_deref(), Some(""), "1.1.0 deleteDeepseekKey clears the model");
    let snap = store.snapshot();
    assert!(!snap.deepseek.has_key && snap.deepseek.key_hint.is_none() && snap.deepseek.models.is_empty());
    assert_eq!(snap.selected, AiEngine::DeepSeek, "the choice stays");
    assert_eq!(snap.effective, Effective::None, "nothing else installed");
}

#[test]
fn glm_region_is_auto_detected_and_auto_model_resolves_by_listing() {
    let env = Env::new();
    let store = env.store();
    let info = store.set_key(CloudProvider::Glm, "cn-bigmodel-key-4242", &CancelToken::new()).unwrap();
    assert_eq!(info.region, CloudRegion::China, "rejected by Z.ai, accepted by BigModel");
    assert!(info.models.iter().all(|m| !m.contains("embedding")), "chat models only: {:?}", info.models);
    assert_eq!(d().string(keys::GLM_REGION).as_deref(), Some("cn"));
    assert_eq!(store.snapshot().glm.region, CloudRegion::China);

    // Auto model ("" stored) with nothing listed this session (fresh store) → resolve() lists once.
    store.set_cloud_model(CloudProvider::Glm, "");
    let fresh = env.store();
    assert_eq!(fresh.snapshot().glm.effective_model(), None);
    assert_eq!(fresh.snapshot().label(), "GLM");
    env.mock.clear_requests();
    match resolve(&fresh).unwrap() {
        ResolvedEngine::Cloud { cred, model, .. } => {
            assert_eq!((cred.provider, cred.region), (CloudProvider::Glm, CloudRegion::China));
            assert_eq!(model, kit_cloud::pick_model(&info.models, None, true).unwrap());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(env.mock.requests().len(), 1);
    resolve(&fresh).unwrap();
    assert_eq!(env.mock.requests().len(), 1, "listing cached for the session");

    store.remove_key(CloudProvider::Glm);
    assert_eq!(store.snapshot().glm.region, CloudRegion::Global);
    assert_eq!(resolve(&store), Err(AgentError::NoModel));
}

/// R22: a switch applies to the NEXT request; the one already resolved keeps its engine.
#[test]
fn switch_applies_to_the_next_request() {
    let env = Env::new();
    env.install_1x("qwen3-4b");
    d().set_string(keys::MODEL_LLM, "qwen3-4b");
    let store = env.store();
    store.set_key(CloudProvider::DeepSeek, "sk-switch-key-0003", &CancelToken::new()).unwrap();
    store.select(AiEngine::Local);
    let running = resolve(&store).unwrap();
    store.select(AiEngine::DeepSeek);
    assert!(matches!(running, ResolvedEngine::Local { .. }), "the running turn is untouched");
    assert_eq!(running.engine_ref().display, "На Mac · Qwen3 4B");
    let next = resolve(&store).unwrap();
    assert_eq!(next.engine_ref().engine, AiEngine::DeepSeek);
    assert_eq!(next.engine_ref().display, "DeepSeek · deepseek-flash");
}

#[test]
fn think_longer_and_change_callbacks() {
    let env = Env::new();
    let store = env.store();
    let seen: Arc<Mutex<Vec<EngineSnapshot>>> = Arc::default();
    let s2 = seen.clone();
    let sub = store.subscribe(Arc::new(move |s: &EngineSnapshot| s2.lock().unwrap().push(s.clone())));

    assert!(!store.snapshot().think_longer);
    store.set_think_longer(true);
    assert_eq!(d().bool(keys::AI_THINK_LONGER), Some(true));
    assert!(store.snapshot().think_longer);
    assert!(!store.snapshot().think_longer_available(), "hidden for local");
    store.select(AiEngine::Glm);
    {
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|s| s.think_longer), "think toggle notified");
        assert_eq!(seen.last().unwrap().selected, AiEngine::Glm);
        assert!(seen.windows(2).all(|w| w[0] != w[1]), "only real changes are emitted");
    }
    // Writes through sage_core settings by someone else (onboarding, Settings) are seen too.
    sage_core::settings::SettingsOn::new(d()).set_llm_model("qwen3.5-2b");
    assert_eq!(seen.lock().unwrap().last().unwrap().local.model_id, "qwen3.5-2b");

    drop(sub);
    let n = seen.lock().unwrap().len();
    store.select(AiEngine::Local);
    assert_eq!(seen.lock().unwrap().len(), n, "unsubscribed");
}

/// The chip/popover read `snapshot()` on the main thread at every redraw: keep it cheap.
#[test]
fn snapshot_is_cheap() {
    let env = Env::new();
    env.install_1x("qwen3-8b-dwq");
    secrets().set("sk-perf-key-0004", DEEPSEEK_KEY_ACCOUNT);
    let store = env.store();
    let t = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(store.snapshot());
    }
    let per = t.elapsed() / 1000;
    eprintln!("EngineStore::snapshot: {per:?}");
    assert!(per < std::time::Duration::from_micros(500), "{per:?}");
}
