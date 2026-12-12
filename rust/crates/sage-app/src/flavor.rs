//! Build flavor (specs/03 §8). `prod` reproduces Sage 1.1.0's identifiers byte for byte; without
//! it the crate builds the side-by-side dev flavor "Sage RS", which never touches the installed
//! Sage's bundle, defaults domain, data or keychain items.

use kit_platform::identity::AppIdentity;

#[cfg(all(feature = "prod", feature = "dev"))]
compile_error!("sage-app: enable at most one of the `prod` / `dev` features");

/// App-specific settings the kit crates receive through their configs.
#[derive(Debug)]
pub struct Flavor {
    /// Salt of the secret-file encryption (`SecretStore.swift:28`).
    pub secret_salt: &'static str,
    /// Legacy keychain service read once for migration; `None` = migration disabled (dev).
    pub keychain_service: Option<&'static str>,
    /// `CFBundleURLSchemes` entry (`sage` / `sage-rs`).
    pub url_scheme: &'static str,
    /// OTA updater active (dev: only with `SAGE_UPDATE_FEED`).
    pub updater_enabled: bool,
    /// Registers the login item by default on first launch (`sage.gen.launch`).
    pub register_login_item: bool,
}

pub const PROD_IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "com.sage.app",
    app_name: "Sage",
    executable: "Sage",
    dir_name: "Sage",
    log_subsystem: "com.sage.app",
    defaults_suite_env: "SAGE_DEFAULTS_SUITE",
    protected_domains: &[],
    temp_prefix: "sage",
    is_dev: false,
};

pub const DEV_IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "com.sage.app.rs",
    app_name: "Sage RS",
    executable: "Sage RS",
    dir_name: "Sage RS",
    log_subsystem: "com.sage.app.rs",
    defaults_suite_env: "SAGE_DEFAULTS_SUITE",
    protected_domains: &["com.sage.app"],
    temp_prefix: "sage-rs",
    is_dev: true,
};

pub const PROD_FLAVOR: Flavor = Flavor {
    secret_salt: "com.sage.app.secret-store.v1",
    keychain_service: Some("com.sage.app"),
    url_scheme: "sage",
    updater_enabled: true,
    register_login_item: true,
};

pub const DEV_FLAVOR: Flavor = Flavor {
    secret_salt: "com.sage.app.rs.secret-store.v1",
    keychain_service: None,
    url_scheme: "sage-rs",
    updater_enabled: false,
    register_login_item: false,
};

#[cfg(feature = "prod")]
pub static IDENTITY: &AppIdentity = &PROD_IDENTITY;
#[cfg(not(feature = "prod"))]
pub static IDENTITY: &AppIdentity = &DEV_IDENTITY;

#[cfg(feature = "prod")]
pub static FLAVOR: &Flavor = &PROD_FLAVOR;
#[cfg(not(feature = "prod"))]
pub static FLAVOR: &Flavor = &DEV_FLAVOR;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_flavor_never_shares_prod_identifiers() {
        assert_ne!(DEV_IDENTITY.bundle_id, PROD_IDENTITY.bundle_id);
        assert_ne!(DEV_IDENTITY.dir_name, PROD_IDENTITY.dir_name);
        assert!(DEV_IDENTITY.protected_domains.contains(&PROD_IDENTITY.bundle_id));
        assert_ne!(DEV_FLAVOR.secret_salt, PROD_FLAVOR.secret_salt);
        assert_ne!(DEV_FLAVOR.url_scheme, PROD_FLAVOR.url_scheme);
        assert!(DEV_FLAVOR.keychain_service.is_none() && !DEV_FLAVOR.updater_enabled);
    }
}
