//! Engine switcher state (ARCHITECTURE §6.10, owner SageEngines): which engine answers — «На Mac»
//! (local model), DeepSeek or GLM — with what model, and whether it can run right now.
//!
//! * [`AiEngine`] / [`EngineRef`]: identity shared with the runtime (answer footers, sessions).
//! * [`EngineStore`]: the single source of truth (selection, per-provider keys and models, «Думать
//!   дольше», readiness), snapshot + change callbacks.
//! * [`EngineResolver`]: what the agent asks at turn start ([`ResolvedEngine`]); a switch therefore
//!   applies to the NEXT request (R22). Never a silent switch: a selected cloud without a key is
//!   `NeedsKey`, a missing local model `ModelNotDownloaded` (R23). «Ответить локально» =
//!   [`EngineResolver::resolve_local`].

mod store;

use std::path::PathBuf;

use kit_cloud::{CloudCredential, CloudProvider, CloudRegion};
use kit_platform::http::CancelToken;
use sage_core::localization::{Key, t};
use serde::{Deserialize, Serialize};

use crate::error::AgentError;
use crate::models::{ModelSpec, ModelState};

pub use store::{EngineConfig, EngineStore, KeyInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiEngine {
    Local,
    DeepSeek,
    Glm,
}

impl AiEngine {
    pub const ALL: [AiEngine; 3] = [AiEngine::Local, AiEngine::DeepSeek, AiEngine::Glm];

    /// `sage.ai.engine` value.
    pub fn id(self) -> &'static str {
        match self {
            AiEngine::Local => "local",
            AiEngine::DeepSeek => "deepseek",
            AiEngine::Glm => "glm",
        }
    }

    pub fn from_id(id: &str) -> Option<AiEngine> {
        Self::ALL.into_iter().find(|e| e.id() == id)
    }

    pub fn cloud(self) -> Option<CloudProvider> {
        match self {
            AiEngine::Local => None,
            AiEngine::DeepSeek => Some(CloudProvider::DeepSeek),
            AiEngine::Glm => Some(CloudProvider::Glm),
        }
    }

    pub fn from_cloud(p: CloudProvider) -> AiEngine {
        match p {
            CloudProvider::DeepSeek => AiEngine::DeepSeek,
            CloudProvider::Glm => AiEngine::Glm,
        }
    }

    /// Name in the UI language: «На Mac» / «DeepSeek» / «GLM».
    pub fn display_name(self) -> &'static str {
        match self.cloud() {
            None => t(Key::EngineLocal),
            Some(p) => p.display_name(),
        }
    }
}

/// The engine + model an answer was produced with (answer footer «DeepSeek · deepseek-flash»).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EngineRef {
    pub engine: AiEngine,
    /// Model id (`qwen3.5-4b`, `deepseek-flash`, `glm-4.6`, …); "" while a cloud auto pick is unknown.
    pub model: String,
    /// Footer label, e.g. «На Mac · Qwen3.5 4B».
    pub display: String,
}

impl EngineRef {
    fn new(engine: AiEngine, model: &str, model_display: &str) -> EngineRef {
        EngineRef { engine, model: model.to_owned(), display: label(engine, model_display) }
    }
}

/// «<engine> · <model>», or just the engine while the model is unknown.
fn label(engine: AiEngine, model_display: &str) -> String {
    if model_display.is_empty() {
        engine.display_name().to_owned()
    } else {
        format!("{} · {model_display}", engine.display_name())
    }
}

/// Whether the selected engine can answer the next request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effective {
    Ready(EngineRef),
    /// Selected cloud provider has no key (chip «Подключить…»).
    NeedsKey(CloudProvider),
    /// Selected local model (id) is not installed (chip «Скачать…»; it may be downloading).
    NeedsDownload(String),
    /// Nothing can answer at all: no key, no local model, nothing downloading (chat setup card).
    None,
}

/// The local engine's model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEngineState {
    /// Selected catalog id (`sage.model.llm`, defaults per 1.1.0/2.0 rules; unknown ids → the 2.0 default).
    pub model_id: &'static str,
    /// «Qwen3.5 4B».
    pub display: &'static str,
    pub installed: bool,
    /// `(done, total)` bytes while the selected model downloads.
    pub downloading: Option<(u64, u64)>,
    /// Full state of the selected model.
    pub state: ModelState,
    /// Installed catalog ids (popover list), catalog order.
    pub installed_ids: Vec<&'static str>,
}

/// One cloud provider's key + model state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudEngineState {
    pub provider: CloudProvider,
    pub has_key: bool,
    /// Masked stored key («sk-••••••••3f2a»), computed when the key is loaded or saved.
    pub key_hint: Option<String>,
    /// Stored model id; `None` = auto (stored "" / absent).
    pub model: Option<String>,
    /// Models listed with the key (GLM: chat models only); empty until listed this session.
    pub models: Vec<String>,
    /// Key validation or model listing in flight.
    pub checking: bool,
    /// Region of the key (GLM: `China` = BigModel).
    pub region: CloudRegion,
    /// Last listing failure (technical text).
    pub list_error: Option<String>,
}

impl CloudEngineState {
    /// The model the next request uses: the stored one, else the fast non-thinking default of the
    /// listed models (`kit_cloud::pick_model(.., prefer_fast: true)`), else unknown.
    pub fn effective_model(&self) -> Option<String> {
        self.model.clone().or_else(|| self.default_model())
    }

    /// The auto pick among the listed models («по умолчанию»).
    pub fn default_model(&self) -> Option<String> {
        kit_cloud::pick_model(&self.models, None, true)
    }
}

/// Subtitle of a cloud model row (popover, Settings, onboarding): «Быстрая» for flash/lite non-thinking
/// ids, else «Умнее, но медленнее»; « · по умолчанию» for the auto pick.
pub fn cloud_model_subtitle(state: &CloudEngineState, id: &str) -> String {
    let kind = if kit_cloud::is_fast(id) && !kit_cloud::is_thinking(id) { Key::EngineCloudFast } else { Key::EngineCloudSmart };
    if state.default_model().as_deref() == Some(id) {
        format!("{} · {}", t(kind), t(Key::EngineCloudDefault))
    } else {
        t(kind).to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineSnapshot {
    pub selected: AiEngine,
    /// `sage.ai.engine` was never written (1.1.0 resolution applied).
    pub selected_implicitly: bool,
    pub effective: Effective,
    pub local: LocalEngineState,
    pub deepseek: CloudEngineState,
    pub glm: CloudEngineState,
    /// «Думать дольше» (cloud only).
    pub think_longer: bool,
}

impl EngineSnapshot {
    pub fn cloud(&self, p: CloudProvider) -> &CloudEngineState {
        match p {
            CloudProvider::DeepSeek => &self.deepseek,
            CloudProvider::Glm => &self.glm,
        }
    }

    /// `(engine name, model)` of the chip: («На Mac», «Qwen3.5 4B») / («DeepSeek», «deepseek-v4-flash»);
    /// the model is `None` while a cloud auto pick is not listed yet.
    pub fn chip_parts(&self) -> (&'static str, Option<String>) {
        let model = match self.selected.cloud() {
            None => Some(self.local.display.to_owned()),
            Some(p) => self.cloud(p).effective_model(),
        };
        (self.selected.display_name(), model)
    }

    /// «На Mac · Qwen3.5 4B» / «DeepSeek · deepseek-flash» / «GLM · glm-…» (R22).
    pub fn label(&self) -> String {
        let (engine, model) = self.chip_parts();
        match model {
            Some(m) => format!("{engine} · {m}"),
            None => engine.to_owned(),
        }
    }

    /// «Думать дольше» applies: the selected engine is a cloud provider with a key (hidden for local).
    pub fn think_longer_available(&self) -> bool {
        self.selected.cloud().is_some_and(|p| self.cloud(p).has_key)
    }

    /// Engine `e` can answer now (popover: enabled segment).
    pub fn is_ready(&self, e: AiEngine) -> bool {
        match e.cloud() {
            None => self.local.installed,
            Some(p) => self.cloud(p).has_key,
        }
    }
}

/// `sage.ai.engine` resolution. Stored (valid) value wins; absent/unknown = 1.1.0 semantics
/// (`SettingsStore.swift:106` `cloudAIActive`): DeepSeek iff its key exists AND `sage.deepseek.model`
/// is non-empty, else local. Returns `(engine, implicit)`.
pub fn selected_engine(stored: Option<&str>, deepseek_key: bool, deepseek_model: &str) -> (AiEngine, bool) {
    match stored.and_then(AiEngine::from_id) {
        Some(e) => (e, false),
        None if deepseek_key && !deepseek_model.is_empty() => (AiEngine::DeepSeek, true),
        None => (AiEngine::Local, true),
    }
}

/// What a turn runs on.
#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedEngine {
    Local {
        spec: &'static ModelSpec,
        /// Installed snapshot directory.
        dir: PathBuf,
    },
    Cloud {
        /// Key + region.
        cred: CloudCredential,
        /// Concrete model id (auto already picked).
        model: String,
        think_longer: bool,
    },
}

impl ResolvedEngine {
    pub fn engine_ref(&self) -> EngineRef {
        match self {
            ResolvedEngine::Local { spec, .. } => EngineRef::new(AiEngine::Local, spec.id, spec.name),
            ResolvedEngine::Cloud { cred, model, .. } => EngineRef::new(AiEngine::from_cloud(cred.provider), model, model),
        }
    }
}

/// Engine resolution the agent runtime codes against (SageAgent's `ProviderSource` builds providers
/// from it).
pub trait EngineResolver: Send + Sync {
    /// The selected engine, resolved at turn start on the turn's worker. May block once per session
    /// for a cloud auto model (`GET /models`, then cached). Errors: `NeedsKey(p)`,
    /// `ModelNotDownloaded(id)`, `NoModel`, `Cancelled`, `Cloud*(p)` from the listing.
    fn resolve(&self, cancel: &CancelToken) -> Result<ResolvedEngine, AgentError>;
    /// «Ответить локально»: the selected local model, whatever engine is selected.
    fn resolve_local(&self) -> Result<ResolvedEngine, AgentError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ARCHITECTURE §6.10 / specs/03 §6.7: absent `sage.ai.engine` = 1.1.0 semantics.
    #[test]
    fn resolution_absent_is_1x_semantics() {
        assert_eq!(selected_engine(None, true, "deepseek-chat"), (AiEngine::DeepSeek, true));
        assert_eq!(selected_engine(None, true, ""), (AiEngine::Local, true), "key without model = local in 1.1.0");
        assert_eq!(selected_engine(None, false, "deepseek-chat"), (AiEngine::Local, true));
        assert_eq!(selected_engine(None, false, ""), (AiEngine::Local, true));
        assert_eq!(selected_engine(Some("openai"), true, "deepseek-chat"), (AiEngine::DeepSeek, true), "unknown = absent");
    }

    #[test]
    fn resolution_explicit_wins() {
        assert_eq!(selected_engine(Some("local"), true, "deepseek-chat"), (AiEngine::Local, false));
        assert_eq!(selected_engine(Some("glm"), false, ""), (AiEngine::Glm, false));
        assert_eq!(selected_engine(Some("deepseek"), false, ""), (AiEngine::DeepSeek, false));
    }

    #[test]
    fn ids_round_trip() {
        for e in AiEngine::ALL {
            assert_eq!(AiEngine::from_id(e.id()), Some(e));
            let stored = match e {
                AiEngine::Local => sage_core::keys::values::ENGINE_LOCAL,
                AiEngine::DeepSeek => sage_core::keys::values::ENGINE_DEEPSEEK,
                AiEngine::Glm => sage_core::keys::values::ENGINE_GLM,
            };
            assert_eq!(e.id(), stored);
            if let Some(p) = e.cloud() {
                assert_eq!(AiEngine::from_cloud(p), e);
                assert_eq!(p.id(), e.id());
            }
        }
    }

    #[test]
    fn auto_cloud_model_prefers_fast_non_thinking() {
        let s = CloudEngineState {
            provider: CloudProvider::DeepSeek,
            has_key: true,
            key_hint: Some("sk-••••••••3f2a".into()),
            model: None,
            models: vec!["deepseek-v4-pro".into(), "deepseek-reasoner".into(), "deepseek-v4-flash".into()],
            checking: false,
            region: CloudRegion::Global,
            list_error: None,
        };
        assert_eq!(s.effective_model().as_deref(), Some("deepseek-v4-flash"));
        let stored = CloudEngineState { model: Some("deepseek-v4-pro".into()), ..s.clone() };
        assert_eq!(stored.effective_model().as_deref(), Some("deepseek-v4-pro"));
        let unknown = CloudEngineState { models: vec![], ..s };
        assert_eq!(unknown.effective_model(), None);
    }
}
