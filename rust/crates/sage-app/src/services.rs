//! Service wiring (`AppComposition.swift`, ARCHITECTURE §5): every long-lived `Clone + Send + Sync` service
//! handle the app owns, built once at launch. Per-vault services (vault, search index, git) live in
//! [`VaultBinding`] and are rebuilt on a vault switch by the model.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kit_cloud::{CloudClient, CloudEndpoints};
use sage_ai::engine::{AiEngine, EngineConfig, EngineSnapshot, EngineStore};
use sage_ai::provider::EngineProviders;
use sage_ai::{Agent, AgentConfig, ProviderSource, Subscription};
use sage_ai::models::{ModelsConfig, ModelsService};
use sage_speech::SpeechService;
use sage_tools::ToolRegistry;
use sage_vault::search::SearchIndex;
use sage_vault::{TrashPolicy, Vault, VaultError, VaultOptions};

/// Endpoint override for every cloud provider (mock server in tests and live QA).
pub const CLOUD_BASE_ENV: &str = "SAGE_CLOUD_BASE";

/// App-wide services. `None` fields = not available in this process (tests, previews).
#[derive(Clone, Default)]
pub struct Services {
    pub agent: Option<Agent>,
    pub engines: Option<EngineStore>,
    pub models: Option<ModelsService>,
    pub speech: Option<SpeechService>,
    /// The resident local model (one per app; idle/memory-pressure unload, R14).
    pub model_host: Option<kit_llm::ModelHost>,
}

/// Paths the services use (`<AS>` = `~/Library/Application Support/<dir_name>`).
#[derive(Clone, Debug)]
pub struct ServicePaths {
    pub app_support: PathBuf,
    /// LLM models root (prod: the 1.x `<AS>/Sage/models/llm/models` keeps the owner's Qwen3; dev: Caches).
    pub models_root: PathBuf,
}

impl ServicePaths {
    pub fn system() -> ServicePaths {
        let id = kit_platform::identity::get();
        let app_support = kit_platform::paths::app_support();
        let models_root = if id.is_dev {
            kit_platform::paths::caches().join("models").join("llm")
        } else {
            app_support.join("models").join("llm").join("models")
        };
        ServicePaths { app_support, models_root }
    }
}

/// The cloud client every engine uses (`SAGE_CLOUD_BASE` → mock server).
pub fn cloud_client() -> CloudClient {
    CloudClient::with_endpoints(CloudEndpoints::from_env(CLOUD_BASE_ENV).unwrap_or_default())
}

/// Switching the global engine away from «На Mac» frees the local model at once (otherwise it stays
/// resident until the host's idle timeout); switching back loads it on the next local request. The
/// unload runs on a worker: it waits for a generation in flight to finish.
pub fn unload_local_on_switch(engines: &EngineStore, host: &kit_llm::ModelHost) -> Subscription {
    let host = host.clone();
    let was_local = AtomicBool::new(engines.snapshot().selected == AiEngine::Local);
    engines.subscribe(Arc::new(move |s: &EngineSnapshot| {
        let local = s.selected == AiEngine::Local;
        if was_local.swap(local, Ordering::SeqCst) && !local {
            let host = host.clone();
            let _ = std::thread::Builder::new().name("sage-llm-unload".into()).spawn(move || host.unload());
        }
    }))
}

impl Services {
    /// Builds the production services. Blocking (secret files, `chats/index.json`): call off the main
    /// thread, after `sage_core::secrets::install()` and the migrations.
    pub fn system(paths: &ServicePaths, speech: SpeechService) -> Services {
        let models = ModelsService::new(ModelsConfig::new(&paths.models_root));
        let engines = EngineStore::new(EngineConfig {
            defaults: kit_platform::prefs::standard(),
            secrets: sage_core::secrets::shared(),
            client: cloud_client(),
            models: models.clone(),
        });
        let model_host = kit_llm::ModelHost::new(kit_llm::HostConfig::default());
        let providers: Arc<dyn ProviderSource> = Arc::new(
            EngineProviders::new(Arc::new(engines.clone()), cloud_client()).with_local_host(model_host.clone()),
        );
        let agent = Agent::new(AgentConfig::new(&paths.app_support), ToolRegistry::standard(), providers);
        Services {
            agent: Some(agent),
            engines: Some(engines),
            models: Some(models),
            speech: Some(speech),
            model_host: Some(model_host),
        }
    }
}

/// The services of the open vault.
#[derive(Clone)]
pub struct VaultBinding {
    pub vault: Vault,
    pub index: SearchIndex,
}

impl VaultBinding {
    /// Opens `root` (watcher on, initial build + index on workers) and binds the per-vault git token
    /// (`sage.git.token:<vault path>`, legacy `sage.git.token` fallback).
    pub fn open(root: &Path, trash: TrashPolicy) -> Result<VaultBinding, VaultError> {
        let vault = Vault::open_with(root, VaultOptions { watch: true, trash })?;
        let account = sage_core::secrets::git_token_account(&root.to_string_lossy());
        vault.git().set_token_source(Some(Arc::new(move || {
            // No store installed (tests, previews) → no token: local/ssh remotes still sync.
            let s = sage_core::secrets::Secrets(kit_secrets::try_shared()?);
            s.non_empty(&account).or_else(|| s.non_empty(sage_core::secrets::GIT_TOKEN_ACCOUNT))
        })));
        let index = SearchIndex::new(&vault);
        Ok(VaultBinding { vault, index })
    }
}
