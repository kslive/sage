# kit-qa — API

In-process half of hidden live QA (the shell half: `scripts/lib/live-qa.sh`, `scripts/lib/mem-bench.sh`,
`scripts/live-qa-report.py`, `scripts/qa-window-watch.swift`).

```rust
pub type StepResult = Result<String, String>;
pub type DoneFn = Box<dyn FnOnce(StepResult)>;

pub struct QaConfig {
    pub env_prefix: &'static str,                              // "SAGE" → SAGE_DEV_ACTIONS, SAGE_QA_RESULTS, …
    pub extra_hooks: &'static [&'static str],                  // more env vars that make a run a test-hook run
    pub always_concealed: &'static [fn() -> &'static AnyClass], // ≤ 3 window classes concealed for the whole QA run
}
impl QaConfig { pub fn env(&self, name: &str) -> String }
pub fn install(config: &'static QaConfig)                      // once at startup (after kit_platform::identity::install)
pub fn config() -> &'static QaConfig

pub trait QaApp {                                              // the app's own verbs, consulted first
    fn exec(&self, t: &Rc<Targets>, verb: &str, arg: &str) -> Option<StepResult>;
    fn start_async(&self, t: &Rc<Targets>, verb: &str, arg: &str, done: DoneFn) -> bool { false }
    fn wait(&self, condition: &str) -> Option<bool> { None }  // `wait:<condition>` polling (e.g. idle)
    fn describe(&self) -> String { String::new() }             // one line for `dump:`
}

// script — the <PREFIX>_DEV_ACTIONS runner
pub struct Targets { window: Rc<kit_ui::appkit::MainWindow>, host: Host,
                     status_menu: Box<dyn Fn() -> Option<Retained<NSMenu>>>, app: Box<dyn QaApp> }
pub fn start_actions(targets: Targets)                         // no-op unless <PREFIX>_DEV_ACTIONS is set
pub fn defer(delay: f64, f: impl Fn() + 'static)
pub fn split_steps(script: &str) -> Vec<String>
pub fn snap_window(t: &Targets, name: &str) -> Result<PathBuf, String>
// runner verbs: wait:<s> | wait:<condition> | until:<s>:<step> | quit | snap:<name> | mark:<label> | relief

// hooks — dev test-hook env vars
pub fn trace(step: &str)                                       // os_log `lifecycle` under AUTOQUIT_AFTER / DEV_ACTIONS
pub fn no_prompts() -> bool                                    // <PREFIX>_NO_PROMPTS=1
pub fn autoquit_after() -> Option<f64>                         // <PREFIX>_AUTOQUIT_AFTER
pub fn hook_vars() -> Vec<String>; pub fn test_hook_active() -> bool
pub fn real_home() -> Option<PathBuf>                          // getpwuid, not redirected by CFFIXED_USER_HOME
pub fn require_test_home()                                     // exit(2) when a hook runs against the real home
pub fn snap_dir() -> PathBuf                                   // <PREFIX>_DEV_SNAP_DIR or ~/Library/Logs/<dir_name>/snaps
pub fn mark(label: &str)                                       // `<label> <unix s>` → <PREFIX>_BENCH_MARKS
pub fn relieve() -> usize                                      // malloc_zone_pressure_relief
pub unsafe fn smoke_dir() -> Option<PathBuf>                   // <PREFIX>_SMOKE_SNAPSHOT; isolates the defaults suite
pub fn write_png(dir, name, view, proposal, scheme) -> Result<PathBuf, String>
pub fn menu_titles(items: &[MenuItem]) -> Vec<String>

// verbs — generic QA verbs (dispatch is crate-internal) + helpers for app verbs
pub fn intercept_activate() -> bool                            // app's activate paths: count instead of activating
pub fn wild(pat: &str, s: &str) -> bool                        // `*` `?` `#`, case-insensitive
pub fn ws_state(window_number: isize) -> String                // window-server view of a window
pub fn assert_window_shown(window: Option<&NSWindow>, want: &str) -> StepResult   // shown|hidden
```

Generic verbs: `scenario log dump snap-others click context choose fill focus type set-text key menu
heartbeat offscreen reveal resize watch-text watch-pixels assert-pref assert-text assert-no-text
assert-hit assert-no-animations assert-root assert-popover assert-menu assert-activated` (target
syntax and details: `src/verbs.rs` header).
