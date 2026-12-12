//! `sage-visual-diff`: renders sage-design components offscreen with kit-ui and diffs them against the
//! SwiftUI references of `rust/tools/swiftui-ref-sage` (Sage 1.1.0 DesignSystem compiled with swiftc),
//! plus the animation-fidelity harness against `rust/tools/swiftui-ref-sage-anim`.
//!
//! ```text
//! sage-visual-diff run --out <dir> [--area design] [--cases 'ds_toggle*'] [--render-refs]
//! sage-visual-diff anim capture --out <dir> | anim report --rust <dir> --out <dir>
//! ```
//! (shared command line: `kit_visual_diff::cli`).

mod anim;
mod design;
mod editor;
mod search;
mod shell;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use kit_platform::identity::{self, AppIdentity};
use kit_visual_diff::Backdrop;
use kit_visual_diff::cli::App;
use sage_design::prelude::*;

/// The tool's own identity (scratch defaults suite `dev.kslive.sage.visual-diff.visual-diff-tests`).
static IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "dev.kslive.sage.visual-diff",
    app_name: "Sage Visual Diff",
    executable: "sage-visual-diff",
    dir_name: "Sage Visual Diff",
    log_subsystem: "dev.kslive.sage.visual-diff",
    defaults_suite_env: "SAGE_DEFAULTS_SUITE",
    protected_domains: &["com.sage.app", "com.sage.app.rs", "com.kslff.ember", "com.kslff.ember.rs"],
    temp_prefix: "sage-visual-diff",
    is_dev: true,
};

fn rust_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `rust/target/swiftui-ref-sage` — the reference tool's build/output dir (`build.sh` default).
fn ref_tool_dir() -> PathBuf {
    rust_root().join("target/swiftui-ref-sage")
}

/// Builds `tools/swiftui-ref-sage` and renders every reference into `dir`.
fn render_refs(dir: &Path) -> Result<(), String> {
    let root = rust_root();
    let status = Command::new("bash")
        .arg(root.join("tools/swiftui-ref-sage/build.sh"))
        .env("OUT", ref_tool_dir())
        .status()
        .map_err(|e| format!("build.sh: {e}"))?;
    if !status.success() {
        return Err(format!("swiftui-ref-sage build failed: {status}"));
    }
    let status = Command::new(ref_tool_dir().join("swiftui-ref-sage"))
        .arg("render")
        .arg(dir)
        .status()
        .map_err(|e| format!("swiftui-ref-sage: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("swiftui-ref-sage render failed: {status}")) }
}

static APP: App = App {
    name: "sage-visual-diff",
    areas: &[("design", design::cases), ("search", search::cases), ("editor", editor::cases), ("shell", shell::cases)],
    // The reference wrapper's `.background(palette.bg)` (accent-independent).
    backdrop: Backdrop { dark: "#08090A", light: "#FFFFFF" },
    refs_env: "SAGE_VISUAL_REFS",
    default_refs: || ref_tool_dir().join("refs"),
    render_refs: Some(render_refs),
    register_fonts: SageFonts::register,
    selftest_fonts: || rust_root().join("kit/crates/kit-ui/tests/fixtures/fonts"),
    scenarios: anim::scenarios,
    reset: || set_palette(ThemePalette::dark(AccentPreset::GREEN)),
    anim_swift_dir: || rust_root().join("target/swiftui-ref-sage-anim/frames"),
    anim_title: "SwiftUI (Sage 1.1.0) vs Rust",
};

fn main() -> ExitCode {
    identity::install(&IDENTITY);
    // SAFETY: first thing in `main` after the identity, no other thread exists yet.
    unsafe { kit_visual_diff::cli::main(&APP) }
}
