//! kit-qa: the in-process half of hidden live QA for kit apps (ported from ember-rs
//! `ember-app/src/{dev,qa}.rs`).
//!
//! * [`hooks`] — dev test-hook env vars (`<PREFIX>_DEV_ACTIONS`, `_AUTOQUIT_AFTER`,
//!   `_SMOKE_SNAPSHOT`, `_NO_PROMPTS`, `_QA_RESULTS`, `_DEV_SNAP_DIR`), the temp-home guard,
//!   lifecycle tracing, snapshot helpers for smoke runs.
//! * [`script`] — the `<PREFIX>_DEV_ACTIONS` step runner (`;`-separated steps, one per run-loop
//!   turn, `wait:`/`until:`/`quit`), dispatching app verbs ([`QaApp`]) before the generic ones.
//! * [`verbs`] — the generic verbs (click/choose/fill/key/menu/resize/watch/heartbeat/dump/…),
//!   the JSON-lines results file and the focus/external-open guards; offscreen parking comes from
//!   `kit_ui::testing::park`.
//!
//! The app installs its [`QaConfig`] (and its `kit_platform::identity`) at startup, implements
//! [`QaApp`] for its own model verbs (routes, recording state, …) and calls
//! [`script::start_actions`] once its main window exists. The shell side (hidden launch, temp
//! home, lock, guards, report) is `scripts/lib/live-qa.sh` + `scripts/live-qa-report.py`.

use std::rc::Rc;
use std::sync::OnceLock;

use objc2::runtime::AnyClass;

pub mod hooks;
pub mod script;
pub mod verbs;

pub use script::{Targets, defer, start_actions};

/// Outcome of one step: `Ok(detail)` passes, `Err(detail)` fails.
pub type StepResult = Result<String, String>;

/// Completion of a multi-turn verb (runs exactly once).
pub type DoneFn = Box<dyn FnOnce(StepResult)>;

/// Per-app QA parameters, installed once at startup ([`install`]).
pub struct QaConfig {
    /// Env-var prefix of the test hooks, e.g. `"SAGE"` → `SAGE_DEV_ACTIONS`, `SAGE_QA_RESULTS`, …
    /// (must match `APP_ENV_PREFIX` of `scripts/lib/live-qa.sh`).
    pub env_prefix: &'static str,
    /// Further env vars (full names) that make a run a test-hook run, e.g. an app's bench
    /// overrides; they get the same temp-home requirement as the built-in hooks.
    pub extra_hooks: &'static [&'static str],
    /// App window classes concealed for the whole QA run (ordered in at window-server alpha 0,
    /// click-through), e.g. a live overlay panel QA checks by behavior, not pixels. At most
    /// three. Functions, so a lazily registered class (`define_class!`) is registered first.
    pub always_concealed: &'static [fn() -> &'static AnyClass],
}

impl QaConfig {
    /// `<PREFIX>_<name>`.
    pub fn env(&self, name: &str) -> String {
        format!("{}_{name}", self.env_prefix)
    }
}

static CONFIG: OnceLock<&'static QaConfig> = OnceLock::new();

/// Installs the app's QA configuration. Call once at startup, before any other kit-qa function;
/// installing a different configuration later panics.
pub fn install(config: &'static QaConfig) {
    let current = *CONFIG.get_or_init(|| config);
    assert!(std::ptr::eq(current, config), "kit_qa::install called twice with different configs");
    assert!(config.always_concealed.len() <= verbs::MAX_APP_CONCEALED, "QaConfig::always_concealed: at most 3 classes");
}

/// The installed configuration; panics when [`install`] was not called.
pub fn config() -> &'static QaConfig {
    CONFIG.get().copied().expect("kit_qa::install was not called")
}

/// The app side of a QA script: its own verbs and state, consulted before the generic verbs.
pub trait QaApp {
    /// Synchronous app verbs (`route:<r>`, `assert-state:<s>`, …); `None` = not an app verb.
    fn exec(&self, t: &Rc<Targets>, verb: &str, arg: &str) -> Option<StepResult>;

    /// Multi-turn app verbs; `false` = not one of them. `done` must run exactly once.
    fn start_async(&self, _t: &Rc<Targets>, _verb: &str, _arg: &str, _done: DoneFn) -> bool {
        false
    }

    /// `wait:<condition>` for a non-numeric condition (e.g. `wait:idle`): `Some(true)` = holds
    /// (the step passes), `Some(false)` = poll again in 0.25 s, `None` = unknown condition.
    fn wait(&self, _condition: &str) -> Option<bool> {
        None
    }

    /// One-line app state for `dump:` (e.g. `route Home`); empty = nothing.
    fn describe(&self) -> String {
        String::new()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::QaConfig;

    pub static CONFIG: QaConfig = QaConfig { env_prefix: "KIT_QA_TEST", extra_hooks: &["KIT_QA_TEST_BENCH"], always_concealed: &[] };

    pub fn install() {
        super::install(&CONFIG);
        kit_platform::identity::install_for_tests();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn env_names_use_the_prefix() {
        super::test_support::install();
        assert_eq!(super::config().env("DEV_ACTIONS"), "KIT_QA_TEST_DEV_ACTIONS");
        assert_eq!(super::config().env("QA_RESULTS"), "KIT_QA_TEST_QA_RESULTS");
    }

    #[test]
    fn install_is_idempotent_for_the_same_config() {
        super::test_support::install();
        super::test_support::install();
    }
}
