//! The persisted cloud choice: engine, model per provider, GLM key region (ported from the cloud
//! part of ember-rs `ember-core/src/settings.rs` + `ember-store` `delete_cloud_key`). Key names
//! and secret account names are supplied by the app ([`CloudKeys`]); values and semantics are
//! shared: engine `local` | `deepseek` | `glm` (absent = 1.x rule, [`Engine::resolve`]), model
//! id `""` = auto, region `cn` = BigModel China (absent/"" = Z.ai). Reading never writes.

use kit_platform::prefs::Defaults;

use crate::client::CloudCredential;
use crate::provider::{CloudProvider, CloudRegion, Engine};

/// App-owned names of everything the cloud choice persists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloudKeys {
    /// Defaults key of the engine ([`Engine::raw_value`]).
    pub engine: &'static str,
    /// Defaults key of the chosen DeepSeek model id (String, "" = auto).
    pub deepseek_model: &'static str,
    /// Defaults key of the chosen GLM model id (String, "" = auto).
    pub glm_model: &'static str,
    /// Defaults key of the GLM key region ([`CloudRegion::raw_value`]).
    pub glm_region: &'static str,
    /// Secret-store account of the DeepSeek API key.
    pub deepseek_account: &'static str,
    /// Secret-store account of the GLM API key.
    pub glm_account: &'static str,
}

impl CloudKeys {
    /// Defaults key of `p`'s model id.
    pub fn model_key(&self, p: CloudProvider) -> &'static str {
        match p {
            CloudProvider::DeepSeek => self.deepseek_model,
            CloudProvider::Glm => self.glm_model,
        }
    }

    /// Secret-store account of `p`'s API key.
    pub fn account(&self, p: CloudProvider) -> &'static str {
        match p {
            CloudProvider::DeepSeek => self.deepseek_account,
            CloudProvider::Glm => self.glm_account,
        }
    }
}

/// [`CloudKeys`] bound to a defaults domain (the app's standard defaults, or a test suite).
#[derive(Clone, Copy)]
pub struct CloudPrefs<'a> {
    pub keys: CloudKeys,
    pub defaults: &'a Defaults,
}

impl<'a> CloudPrefs<'a> {
    pub fn new(keys: CloudKeys, defaults: &'a Defaults) -> Self {
        Self { keys, defaults }
    }

    /// Raw stored engine value (`None` = never chosen).
    pub fn stored_engine(&self) -> Option<String> {
        self.defaults.string(self.keys.engine)
    }

    /// Where generation runs ([`Engine::resolve`]; `has_key` = the provider's secret is stored).
    pub fn engine(&self, has_key: impl Fn(CloudProvider) -> bool) -> Engine {
        Engine::resolve(self.stored_engine().as_deref(), has_key)
    }

    pub fn set_engine(&self, e: Engine) {
        self.defaults.set_string(self.keys.engine, e.raw_value());
    }

    /// The provider used right now, or `None` = local ([`Engine::active_cloud`]).
    pub fn active_provider(&self, has_key: impl Fn(CloudProvider) -> bool) -> Option<CloudProvider> {
        Engine::active_cloud(self.stored_engine().as_deref(), has_key)
    }

    /// Chosen model id of `p`; `None` when none stored or empty (= auto).
    pub fn model_id(&self, p: CloudProvider) -> Option<String> {
        self.defaults.string(self.keys.model_key(p)).filter(|v| !v.is_empty())
    }

    /// Stores `p`'s model id (`""` = auto).
    pub fn set_model_id(&self, p: CloudProvider, model: &str) {
        self.defaults.set_string(self.keys.model_key(p), model);
    }

    /// Region of `p`'s key (DeepSeek: always global).
    pub fn region(&self, p: CloudProvider) -> CloudRegion {
        match p {
            CloudProvider::DeepSeek => CloudRegion::Global,
            CloudProvider::Glm => CloudRegion::from_raw(&self.defaults.string(self.keys.glm_region).unwrap_or_default()),
        }
    }

    /// Stores the region of `p`'s key (no-op for DeepSeek).
    pub fn set_region(&self, p: CloudProvider, r: CloudRegion) {
        if p == CloudProvider::Glm {
            self.defaults.set_string(self.keys.glm_region, r.raw_value());
        }
    }

    /// The prefs half of "delete key": removes `p`'s model choice and, for GLM, its region. The
    /// app deletes the secret itself (account [`CloudKeys::account`]).
    pub fn forget_provider(&self, p: CloudProvider) {
        self.defaults.remove(self.keys.model_key(p));
        if p == CloudProvider::Glm {
            self.defaults.remove(self.keys.glm_region);
        }
    }

    /// Credential of the provider in use right now; `None` = local. `key` reads a stored key
    /// (`None` or empty = absent).
    pub fn active_credential(&self, key: impl Fn(CloudProvider) -> Option<String>) -> Option<CloudCredential> {
        let key = |p| key(p).filter(|k| !k.is_empty());
        let provider = self.active_provider(|p| key(p).is_some())?;
        Some(CloudCredential { provider, key: key(provider)?, region: self.region(provider) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: CloudKeys = CloudKeys {
        engine: "kit.tests.engine",
        deepseek_model: "kit.tests.deepseekModel",
        glm_model: "kit.tests.glmModel",
        glm_region: "kit.tests.glmRegion",
        deepseek_account: "kit-tests-deepseek",
        glm_account: "kit-tests-glm",
    };

    /// A throw-away suite per test (never an app domain), emptied on creation; on drop (also when
    /// the test panics) every key is removed and the empty plist cfprefsd leaves behind is deleted.
    struct TestSuite(Defaults);
    impl TestSuite {
        fn clear(&self) {
            for k in kit_platform::prefs::persistent_domain_keys(self.0.domain()) {
                self.0.remove(&k);
            }
            self.0.synchronize();
        }
    }
    impl Drop for TestSuite {
        fn drop(&mut self) {
            self.clear();
            let suite = self.0.domain();
            // cfprefsd writes the emptied domain back as an empty plist seconds later; a client
            // that changes it and exits (`defaults`) flushes that write now, then the file can go.
            for args in [&["write", suite, "kit.flush", "1"][..], &["delete", suite]] {
                let _ = std::process::Command::new("/usr/bin/defaults").args(args).stderr(std::process::Stdio::null()).status();
            }
            if let Some(home) = std::env::var_os("HOME") {
                let _ = std::fs::remove_file(std::path::Path::new(&home).join(format!("Library/Preferences/{suite}.plist")));
            }
        }
    }

    fn with_prefs(name: &str, f: impl FnOnce(CloudPrefs<'_>)) {
        let suite = TestSuite(Defaults::suite(&format!("dev.kslive.kit.cloud-tests.{name}")).unwrap());
        suite.clear();
        f(CloudPrefs::new(KEYS, &suite.0));
    }

    #[test]
    fn key_lookup() {
        assert_eq!(KEYS.model_key(CloudProvider::DeepSeek), KEYS.deepseek_model);
        assert_eq!(KEYS.model_key(CloudProvider::Glm), KEYS.glm_model);
        assert_eq!(KEYS.account(CloudProvider::DeepSeek), KEYS.deepseek_account);
        assert_eq!(KEYS.account(CloudProvider::Glm), KEYS.glm_account);
    }

    /// Cloud keys are additive: a 1.x domain (only the DeepSeek model) keeps DeepSeek active
    /// when its key exists, and nothing is written until the user acts.
    #[test]
    fn additive_and_migrates_1x() {
        with_prefs("legacy", |p| {
            p.defaults.set_string(KEYS.deepseek_model, "deepseek-chat");
            let ds_key = |c: CloudProvider| c == CloudProvider::DeepSeek;
            assert_eq!(p.active_provider(ds_key), Some(CloudProvider::DeepSeek));
            assert_eq!(p.active_provider(|_| false), None);
            assert_eq!(p.engine(ds_key), Engine::Cloud(CloudProvider::DeepSeek));
            assert_eq!(p.model_id(CloudProvider::DeepSeek).as_deref(), Some("deepseek-chat"));
            assert_eq!(p.model_id(CloudProvider::Glm), None);
            assert_eq!(p.region(CloudProvider::Glm), CloudRegion::Global);
            assert_eq!(p.stored_engine(), None, "reading never writes");
            p.set_model_id(CloudProvider::DeepSeek, "");
            assert_eq!(p.model_id(CloudProvider::DeepSeek), None, "\"\" = auto");
        });
    }

    #[test]
    fn setters_persist_and_forget_clears() {
        with_prefs("setters", |p| {
            p.set_engine(Engine::Cloud(CloudProvider::Glm));
            p.set_model_id(CloudProvider::Glm, "glm-5.3-flash");
            p.set_region(CloudProvider::Glm, CloudRegion::China);
            p.set_region(CloudProvider::DeepSeek, CloudRegion::China); // no-op
            assert_eq!(p.defaults.string(KEYS.engine).as_deref(), Some("glm"));
            assert_eq!(p.defaults.string(KEYS.glm_model).as_deref(), Some("glm-5.3-flash"));
            assert_eq!(p.defaults.string(KEYS.glm_region).as_deref(), Some("cn"));
            assert_eq!(p.defaults.string(KEYS.deepseek_model), None);
            assert_eq!(p.region(CloudProvider::DeepSeek), CloudRegion::Global);

            let cred = p.active_credential(|c| (c == CloudProvider::Glm).then(|| "glm-key".to_string())).unwrap();
            assert_eq!((cred.provider, cred.key.as_str(), cred.region), (CloudProvider::Glm, "glm-key", CloudRegion::China));
            // Empty stored key = absent → local.
            assert!(p.active_credential(|_| Some(String::new())).is_none());

            p.forget_provider(CloudProvider::Glm);
            assert_eq!(p.model_id(CloudProvider::Glm), None);
            assert_eq!(p.region(CloudProvider::Glm), CloudRegion::Global);
            assert_eq!(p.stored_engine().as_deref(), Some("glm"), "the engine choice stays");
            p.set_engine(Engine::Local);
            assert_eq!(p.engine(|_| true), Engine::Local);
        });
    }
}
