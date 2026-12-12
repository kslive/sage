//! The command line every app's visual-diff binary shares (ported from ember-rs
//! `ember-visual-diff/src/main.rs`). The app's `main` is one call:
//!
//! ```ignore
//! fn main() -> std::process::ExitCode {
//!     kit_platform::identity::install(&MY_IDENTITY);
//!     // SAFETY: first thing in `main`, no other thread yet.
//!     unsafe { kit_visual_diff::cli::main(&APP) }
//! }
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kit_ui::prelude::*;

use crate::anim::{self, CaptureEnv, Scenario};
use crate::case::{self, Backdrop, Case, Run, SCALE};
use crate::diff::Tolerance;
use crate::glob::matches;
use crate::selftest;

/// One `--area` of the catalog: its name and its cases.
pub type Area = (&'static str, fn() -> Vec<Case>);

/// Renders the app's SwiftUI references into a directory.
pub type RenderRefs = fn(&Path) -> Result<(), String>;

/// What an app plugs into the shared command line.
pub struct App {
    /// Binary name for the usage text.
    pub name: &'static str,
    /// Case areas (`--area`), in catalog order.
    pub areas: &'static [Area],
    /// The reference tool's window background.
    pub backdrop: Backdrop,
    /// Env var naming the default reference directory (e.g. `SAGE_VISUAL_REFS`).
    pub refs_env: &'static str,
    /// Reference directory when neither `--refs` nor `refs_env` is given.
    pub default_refs: fn() -> PathBuf,
    /// Builds the app's SwiftUI reference tool and renders every reference into the directory
    /// (`--render-refs`); `None` = not supported.
    pub render_refs: Option<RenderRefs>,
    /// Registers the fonts the cases and scenarios use.
    pub register_fonts: fn() -> Result<(), String>,
    /// Directory holding `selftest::SELFTEST_FONT` (`selftest`).
    pub selftest_fonts: fn() -> PathBuf,
    /// Animation scenarios (`anim`); empty = no animation harness.
    pub scenarios: fn() -> Vec<Scenario>,
    /// Restores the global appearance before each scenario capture.
    pub reset: fn(),
    /// Default `anim report --swift` directory.
    pub anim_swift_dir: fn() -> PathBuf,
    /// Heading of the animation report (e.g. `"SwiftUI (App 1.x) vs Rust"`).
    pub anim_title: &'static str,
}

fn usage(app: &App) -> String {
    let n = app.name;
    let areas = app.areas.iter().map(|(a, _)| *a).collect::<Vec<_>>().join("|");
    format!(
        "usage:
  {n} [run] --out <dir> [--area {areas}] [--cases <glob>[,<glob>...]] [--refs <dir>]... [--render-refs] [--title <t>] [--no-fail]
  {n} list [--area <a>] [--cases <glob>]
  {n} compare <reference.png> <actual.png> --out <dir> [--name <n>] [--scale <s>] [--threshold <t>] [--max-diff-percent <p>]
  {n} selftest --out <dir>
  {n} anim capture --out <dir> [--cases <glob>] | anim report [--swift <dir>] --rust <dir> --out <dir> [--cases <glob>]
--refs defaults to ${} or the app's reference output dir; --render-refs (re)builds the SwiftUI reference tool and renders into the first --refs dir.",
        app.refs_env
    )
}

pub struct Args {
    pub positional: Vec<String>,
    flags: HashMap<String, Vec<String>>,
}

impl Args {
    pub fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        const SWITCHES: [&str; 3] = ["--render-refs", "--no-fail", "--help"];
        let mut positional = Vec::new();
        let mut flags: HashMap<String, Vec<String>> = HashMap::new();
        let mut it = raw.peekable();
        while let Some(a) = it.next() {
            if let Some(stripped) = a.strip_prefix("--") {
                if let Some((k, v)) = stripped.split_once('=') {
                    flags.entry(format!("--{k}")).or_default().push(v.to_string());
                } else if SWITCHES.contains(&a.as_str()) {
                    flags.entry(a).or_default();
                } else {
                    let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
                    flags.entry(a).or_default().push(v);
                }
            } else {
                positional.push(a);
            }
        }
        Ok(Args { positional, flags })
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.flags.get(k).and_then(|v| v.last()).map(String::as_str)
    }
    pub fn all(&self, k: &str) -> Vec<String> {
        self.flags.get(k).cloned().unwrap_or_default()
    }
    pub fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }
    pub fn f64(&self, k: &str, default: f64) -> Result<f64, String> {
        self.get(k).map_or(Ok(default), |v| v.parse().map_err(|_| format!("{k}: not a number: {v}")))
    }
}

/// Runs the command line of `app` and returns the exit code (0 pass, 1 fail, 2 usage/error).
/// Cases may touch preferences: unless the identity's defaults-suite env var is set, it is
/// pointed at `<bundle_id>.visual-diff-tests`, never the app's real domain.
///
/// # Safety
/// Mutates the process environment: call first thing in `main` (after installing the
/// `kit_platform` identity), before any other thread exists.
pub unsafe fn main(app: &App) -> ExitCode {
    let id = kit_platform::identity::get();
    if std::env::var_os(id.defaults_suite_env).is_none() {
        // SAFETY: the caller guarantees a single-threaded process.
        unsafe { std::env::set_var(id.defaults_suite_env, format!("{}.visual-diff-tests", id.bundle_id)) };
    }
    let usage = usage(app);
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{usage}");
            return ExitCode::from(2);
        }
    };
    if args.has("--help") {
        println!("{usage}");
        return ExitCode::SUCCESS;
    }
    let cmd = args.positional.first().map(String::as_str).unwrap_or("run");
    let res = match cmd {
        "run" => run(app, &args),
        "list" => list(app, &args),
        "compare" => compare_files(&args, &usage),
        "selftest" => out_dir(&args, &usage).and_then(|o| selftest::run(&o, &(app.selftest_fonts)())),
        "anim" => anim_cmd(app, &args),
        other => Err(format!("unknown command {other}\n{usage}")),
    };
    match res {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

fn out_dir(args: &Args, usage: &str) -> Result<PathBuf, String> {
    args.get("--out").map(PathBuf::from).ok_or_else(|| format!("--out <dir> is required\n{usage}"))
}

/// The catalog, optionally restricted to `--area`.
pub fn selected_cases(app: &App, area: Option<&str>) -> Result<Vec<Case>, String> {
    match area {
        None => Ok(app.areas.iter().flat_map(|(_, cases)| cases()).collect()),
        Some(a) => app.areas.iter().find(|(n, _)| *n == a).map(|(_, cases)| cases()).ok_or_else(|| {
            format!("unknown --area {a} ({})", app.areas.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))
        }),
    }
}

fn list(app: &App, args: &Args) -> Result<bool, String> {
    let pats = args.get("--cases").unwrap_or("*");
    for c in selected_cases(app, args.get("--area"))?.iter().filter(|c| matches(pats, &c.name)) {
        println!("{}\t{}x{}\t{}", c.name, c.width, c.height, case::scheme_name(c.scheme));
    }
    Ok(true)
}

fn run(app: &App, args: &Args) -> Result<bool, String> {
    let usage = usage(app);
    let out = out_dir(args, &usage)?;
    let pattern = args.get("--cases").unwrap_or("*").to_string();
    let mut refs: Vec<PathBuf> = args.all("--refs").into_iter().map(PathBuf::from).collect();
    if refs.is_empty() {
        refs.push(std::env::var_os(app.refs_env).map(PathBuf::from).unwrap_or_else(app.default_refs));
    }
    if args.has("--render-refs") {
        let render = app.render_refs.ok_or("--render-refs: this app has no reference renderer")?;
        render(&refs[0])?;
    }
    (app.register_fonts)()?;
    let cases = selected_cases(app, args.get("--area"))?;
    let all = selected_cases(app, None)?;
    let catalog: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
    let title = args.get("--title").map(str::to_string).unwrap_or_else(|| format!("{} — {pattern}", app.name));
    let ok = case::run(&Run { out: &out, cases: &cases, catalog: &catalog, pattern: &pattern, refs: &refs, title: &title, backdrop: &app.backdrop })?;
    Ok(ok || args.has("--no-fail"))
}

fn compare_files(args: &Args, usage: &str) -> Result<bool, String> {
    let [_, a, b] = args.positional.as_slice() else {
        return Err(format!("compare needs <reference.png> <actual.png>\n{usage}"));
    };
    let out = out_dir(args, usage)?;
    let tol = Tolerance {
        threshold: args.f64("--threshold", Tolerance::default().threshold)?,
        max_diff_percent: args.f64("--max-diff-percent", Tolerance::default().max_diff_percent)?,
        include_aa: false,
    };
    case::compare_files(Path::new(a), Path::new(b), &out, args.get("--name"), args.f64("--scale", SCALE)?, tol)
}

/// `anim capture --out <dir> [--cases …]` | `anim report [--swift <dir>] --rust <dir> --out <dir> [--cases …]`.
fn anim_cmd(app: &App, args: &Args) -> Result<bool, String> {
    let usage = usage(app);
    let filter = args.get("--cases");
    let scenarios = (app.scenarios)();
    if scenarios.is_empty() {
        return Err(format!("{} has no animation scenarios", app.name));
    }
    match args.positional.get(1).map(String::as_str) {
        Some("capture") => {
            (app.register_fonts)()?;
            let env = CaptureEnv { reset: &app.reset, backdrop: app.backdrop.color(ColorScheme::Dark) };
            anim::capture_all(&scenarios, &out_dir(args, &usage)?, filter, &env).map(|_| true)
        }
        Some("report") => {
            let swift = args.get("--swift").map(PathBuf::from).unwrap_or_else(app.anim_swift_dir);
            let rust = args.get("--rust").map(PathBuf::from).ok_or("--rust <dir> is required")?;
            anim::report(&scenarios, &swift, &rust, &out_dir(args, &usage)?, filter, app.anim_title)
        }
        _ => Err(usage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Args {
        Args::parse(v.iter().map(|s| s.to_string())).unwrap()
    }

    #[test]
    fn parses_flags_switches_and_positionals() {
        let a = args(&["compare", "a.png", "--out", "o", "--refs=r1", "--refs", "r2", "--no-fail", "b.png", "--scale", "3"]);
        assert_eq!(a.positional, ["compare", "a.png", "b.png"]);
        assert_eq!(a.get("--out"), Some("o"));
        assert_eq!(a.all("--refs"), ["r1", "r2"]);
        assert!(a.has("--no-fail") && !a.has("--render-refs"));
        assert_eq!(a.f64("--scale", 2.0), Ok(3.0));
        assert_eq!(a.f64("--threshold", 0.1), Ok(0.1));
        assert!(Args::parse(["--out".to_string()].into_iter()).is_err());
        assert!(args(&["--scale", "x"]).f64("--scale", 1.0).is_err());
    }

    fn one() -> Vec<Case> {
        vec![Case::new("a_one", 10.0, 10.0, || EmptyView::new().into_view())]
    }
    fn two() -> Vec<Case> {
        vec![Case::new("b_two", 10.0, 10.0, || EmptyView::new().into_view()).light()]
    }

    static APP: App = App {
        name: "test-visual-diff",
        areas: &[("first", one), ("second", two)],
        backdrop: Backdrop { dark: "#000000", light: "#FFFFFF" },
        refs_env: "KIT_VISUAL_DIFF_TEST_REFS",
        default_refs: std::env::temp_dir,
        render_refs: None,
        register_fonts: || Ok(()),
        selftest_fonts: std::env::temp_dir,
        scenarios: Vec::new,
        reset: || {},
        anim_swift_dir: std::env::temp_dir,
        anim_title: "test",
    };

    #[test]
    fn areas_select_cases() {
        assert_eq!(selected_cases(&APP, None).unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a_one", "b_two"]);
        assert_eq!(selected_cases(&APP, Some("second")).unwrap()[0].name, "b_two");
        assert!(selected_cases(&APP, Some("nope")).map(|_| ()).unwrap_err().contains("first, second"));
        assert!(usage(&APP).contains("--area first|second"));
        assert!(anim_cmd(&APP, &args(&["anim", "capture"])).unwrap_err().contains("no animation scenarios"));
    }
}
