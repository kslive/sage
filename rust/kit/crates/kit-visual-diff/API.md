# kit-visual-diff — API

Library (no binary): each app builds its own `<app>-visual-diff` bin from its catalog + `cli::main`.

```rust
// lib
pub fn straight(img: &kit_ui::RgbaImage) -> Image            // premultiplied → straight alpha
pub use case::{Backdrop, Case}; pub use diff::{compare, Image, Tolerance}; pub use glob::matches;

// diff — pixelmatch-style perceptual diff
pub struct Image { width, height, data }                      // straight-alpha sRGB RGBA8
impl Image { new, filled, px, read_png, decode_png, encode_png, write_png }
pub struct Tolerance { threshold: f64, max_diff_percent: f64, include_aa: bool }   // Default: 0.1 / 0.5 % / false
pub struct Metrics { pass, diff_pixels, diff_percent, aa_pixels, max_channel_delta, mean_channel_delta, boxes, … }
pub fn compare(reference: &Image, actual: &Image, tol: &Tolerance) -> (Metrics, DiffImages)

// report — self-contained HTML (inline data URIs) + report.json
pub enum Status { Pass, Fail, MissingReference, NotPorted, Error }
pub struct CaseResult { name, category, description, scheme, width, height, scale, status, message, tolerance, metrics, render_ms, images }
pub fn write(out: &Path, title: &str, refs: &str, cases: &[CaseResult]) -> Result<PathBuf, String>
pub fn summarize(cases: &[CaseResult]) -> Summary
pub fn base64(bytes: &[u8]) -> String

// case — static cases vs a reference tool's manifest.json + <name>.png
pub const SCALE: f64 = 2.0;
pub struct Backdrop { dark: &'static str, light: &'static str }   // hex; the reference tool's background
pub struct Case { name: String, width, height, scheme, build: Rc<dyn Fn() -> View>, tolerance }
impl Case { new(name, w, h, build), light(), scheme(s), tolerance(t), framed(&Backdrop) -> View }
pub struct RefEntry { dir, category, scheme, width, height, description }
pub fn load_manifests(dirs: &[PathBuf]) -> Result<(Vec<String>, HashMap<String, RefEntry>), String>
pub fn run_case(case: &Case, entry: Option<&RefEntry>, backdrop: &Backdrop) -> CaseResult
pub struct Run<'a> { out, cases, catalog, pattern, refs, title, backdrop }
pub fn run(r: &Run) -> Result<bool, String>
pub fn compare_files(reference, actual, out, name: Option<&str>, scale, tol) -> Result<bool, String>
pub fn scheme_name(ColorScheme) -> &'static str

// glob
pub fn matches(pats: &str, name: &str) -> bool              // `*`/`?`, comma-separated alternatives

// selftest — CARenderer snapshot fidelity vs SwiftUI ImageRenderer (needs swiftc + GUI session)
pub const SELFTEST_FONT: &str = "Geist-SemiBold";
pub fn run(out: &Path, fonts: &Path) -> Result<bool, String>

// anim — animation fidelity harness
pub enum Step { Click(Point), Down(Point), Up(Point), Hover(Point), Exit, Run(&'static str, Rc<dyn Fn()>) }
impl Step { run(what, f), label() }
pub struct Scenario { name, width, height, roi, duration, steps, build, expect, track, round_trip, period, note, redesign }
impl Scenario { new(name, w, h, roi, duration, steps, expect, build), scale() }
pub fn primitives() -> Vec<Scenario>                          // engine-level scenarios (prim_*)
pub struct CaptureEnv<'a> { reset: &'a dyn Fn(), backdrop: Color }
pub fn capture(s: &Scenario, dir: &Path, env: &CaptureEnv) -> Result<(), String>
pub fn capture_all(scenarios: &[Scenario], out: &Path, filter: Option<&str>, env: &CaptureEnv) -> Result<(), String>
pub fn report(scenarios: &[Scenario], swift: &Path, rust: &Path, out: &Path, filter: Option<&str>, title: &str) -> Result<bool, String>
pub fn load(dir: &Path) -> Result<Seq, String>; pub struct Curve; pub enum Status { Match, Deliberate, Mismatch }; pub struct Verdict
// env: KIT_ANIM_RENDER_IN_CONTEXT=1 → renderInContext frames instead of CARenderer

// cli — the shared command line (run | list | compare | selftest | anim capture|report)
pub type Area = (&'static str, fn() -> Vec<Case>);
pub type RenderRefs = fn(&Path) -> Result<(), String>;
pub struct App { name, areas, backdrop, refs_env, default_refs, render_refs, register_fonts, selftest_fonts,
                 scenarios, reset, anim_swift_dir, anim_title }
pub unsafe fn main(app: &App) -> ExitCode    // first thing in main: sets <identity suite env> = <bundle_id>.visual-diff-tests if unset
pub struct Args; impl Args { parse, get, all, has, f64 }
pub fn selected_cases(app: &App, area: Option<&str>) -> Result<Vec<Case>, String>
```
