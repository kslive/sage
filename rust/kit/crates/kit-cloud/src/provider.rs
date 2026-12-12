//! Cloud providers, key regions and the engine choice (ported from ember-rs
//! `ember-core/src/cloud.rs`). Pure values: persistence key names belong to the app
//! ([`crate::CloudKeys`]).

/// A cloud LLM provider (OpenAI-compatible chat completions API).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloudProvider {
    DeepSeek,
    /// Zhipu AI GLM (Z.ai international / BigModel China).
    Glm,
}

impl CloudProvider {
    pub const ALL: [CloudProvider; 2] = [CloudProvider::DeepSeek, CloudProvider::Glm];

    /// Persisted id (the engine value, see [`Engine::raw_value`]).
    pub fn id(self) -> &'static str {
        match self {
            CloudProvider::DeepSeek => "deepseek",
            CloudProvider::Glm => "glm",
        }
    }

    pub fn from_id(id: &str) -> Option<CloudProvider> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Brand name shown in the UI and in toasts.
    pub fn display_name(self) -> &'static str {
        match self {
            CloudProvider::DeepSeek => "DeepSeek",
            CloudProvider::Glm => "GLM",
        }
    }
}

/// API region a key belongs to. Only GLM has two (separate accounts and keys):
/// international Z.ai (`api.z.ai`) and mainland-China BigModel (`open.bigmodel.cn`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CloudRegion {
    #[default]
    Global,
    China,
}

impl CloudRegion {
    /// Persisted value of the region key ("" = global).
    pub fn raw_value(self) -> &'static str {
        match self {
            CloudRegion::Global => "",
            CloudRegion::China => "cn",
        }
    }

    pub fn from_raw(raw: &str) -> CloudRegion {
        if raw == "cn" { CloudRegion::China } else { CloudRegion::Global }
    }
}

/// Where generation runs: the local model or a cloud provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Engine {
    Local,
    Cloud(CloudProvider),
}

impl Engine {
    pub const ALL: [Engine; 3] =
        [Engine::Local, Engine::Cloud(CloudProvider::DeepSeek), Engine::Cloud(CloudProvider::Glm)];

    /// Persisted value: `local` | `deepseek` | `glm`.
    pub fn raw_value(self) -> &'static str {
        match self {
            Engine::Local => "local",
            Engine::Cloud(p) => p.id(),
        }
    }

    pub fn from_raw(raw: &str) -> Option<Engine> {
        if raw == "local" { Some(Engine::Local) } else { CloudProvider::from_id(raw).map(Engine::Cloud) }
    }

    /// The engine the user chose; with nothing (valid) stored — every 1.x install, where a
    /// DeepSeek key meant "use the cloud" — DeepSeek when it has a key, else local.
    pub fn resolve(stored: Option<&str>, has_key: impl Fn(CloudProvider) -> bool) -> Engine {
        match stored.and_then(Engine::from_raw) {
            Some(e) => e,
            None if has_key(CloudProvider::DeepSeek) => Engine::Cloud(CloudProvider::DeepSeek),
            None => Engine::Local,
        }
    }

    /// The cloud provider actually used: the chosen one, and only while it has a key.
    pub fn active_cloud(stored: Option<&str>, has_key: impl Fn(CloudProvider) -> bool) -> Option<CloudProvider> {
        match Self::resolve(stored, &has_key) {
            Engine::Cloud(p) if has_key(p) => Some(p),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for p in CloudProvider::ALL {
            assert_eq!(CloudProvider::from_id(p.id()), Some(p));
        }
        for e in Engine::ALL {
            assert_eq!(Engine::from_raw(e.raw_value()), Some(e));
        }
        assert_eq!(Engine::from_raw(""), None);
        assert_eq!(Engine::from_raw("openai"), None);
        assert_eq!(CloudRegion::from_raw("cn"), CloudRegion::China);
        assert_eq!(CloudRegion::from_raw(""), CloudRegion::Global);
        assert_eq!(CloudRegion::from_raw("garbage"), CloudRegion::Global);
    }

    /// 1.x users never stored an engine: a DeepSeek key keeps them on DeepSeek, zero action.
    #[test]
    fn legacy_install_without_engine_key_migrates_by_key_presence() {
        let ds = |p: CloudProvider| p == CloudProvider::DeepSeek;
        let none = |_: CloudProvider| false;
        assert_eq!(Engine::resolve(None, ds), Engine::Cloud(CloudProvider::DeepSeek));
        assert_eq!(Engine::active_cloud(None, ds), Some(CloudProvider::DeepSeek));
        assert_eq!(Engine::resolve(None, none), Engine::Local);
        assert_eq!(Engine::active_cloud(None, none), None);
        // Unknown stored value behaves like "nothing stored".
        assert_eq!(Engine::active_cloud(Some("x"), ds), Some(CloudProvider::DeepSeek));
        // A GLM-only key without a stored engine stays local (saving a key stores the engine).
        assert_eq!(Engine::active_cloud(None, |p| p == CloudProvider::Glm), None);
    }

    #[test]
    fn explicit_choice_wins_and_needs_a_key() {
        let both = |_: CloudProvider| true;
        assert_eq!(Engine::active_cloud(Some("local"), both), None);
        assert_eq!(Engine::active_cloud(Some("glm"), both), Some(CloudProvider::Glm));
        assert_eq!(Engine::active_cloud(Some("deepseek"), both), Some(CloudProvider::DeepSeek));
        // Chosen provider without a key → local (never silently another provider).
        assert_eq!(Engine::active_cloud(Some("glm"), |p| p == CloudProvider::DeepSeek), None);
        assert_eq!(Engine::resolve(Some("glm"), |_| false), Engine::Cloud(CloudProvider::Glm));
    }
}
