//! The app's `ProviderSource`: resolves the selected engine (SageEngines' `EngineResolver` =
//! `EngineStore`) at turn start into a concrete provider — never a silent switch (R23).

use std::sync::Arc;

use kit_cloud::CloudClient;
use kit_platform::http::CancelToken;

use super::{CloudChatProvider, Provider, ProviderSource};
use crate::engine::{EngineResolver, ResolvedEngine};
use crate::error::AgentError;

pub struct EngineProviders {
    engines: Arc<dyn EngineResolver>,
    client: CloudClient,
    #[cfg(feature = "local")]
    host: Option<kit_llm::ModelHost>,
}

impl EngineProviders {
    /// `client`: `CloudClient::with_endpoints(CloudEndpoints::from_env("SAGE_CLOUD_BASE")…)` in the app,
    /// a mock server's client in tests.
    pub fn new(engines: Arc<dyn EngineResolver>, client: CloudClient) -> EngineProviders {
        EngineProviders {
            engines,
            client,
            #[cfg(feature = "local")]
            host: None,
        }
    }

    /// The resident local model host (one per app; kept loaded while a chat is active, R14).
    #[cfg(feature = "local")]
    pub fn with_local_host(mut self, host: kit_llm::ModelHost) -> EngineProviders {
        self.host = Some(host);
        self
    }

    fn build(&self, r: ResolvedEngine) -> Result<Arc<dyn Provider>, AgentError> {
        match r {
            ResolvedEngine::Cloud { cred, model, think_longer } => {
                Ok(Arc::new(CloudChatProvider::new(self.client.clone(), cred, model, think_longer)))
            }
            #[cfg(feature = "local")]
            ResolvedEngine::Local { spec, dir } => match &self.host {
                Some(host) => Ok(Arc::new(super::local::LocalProvider::new(host.clone(), spec, dir))),
                None => Err(AgentError::LoadFailed("local model host not configured".into())),
            },
            #[cfg(not(feature = "local"))]
            ResolvedEngine::Local { spec, .. } => {
                Err(AgentError::LoadFailed(format!("{}: this build has no local engine (sage-ai feature `local`)", spec.id)))
            }
        }
    }
}

impl ProviderSource for EngineProviders {
    fn current(&self) -> Result<Arc<dyn Provider>, AgentError> {
        let r = self.engines.resolve(&CancelToken::new())?;
        self.build(r)
    }

    fn local(&self) -> Result<Arc<dyn Provider>, AgentError> {
        let r = self.engines.resolve_local()?;
        self.build(r)
    }
}
