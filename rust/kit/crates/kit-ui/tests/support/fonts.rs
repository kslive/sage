//! Registers the test fixture fonts (`tests/fixtures/fonts`: Geist, SIL OFL — the faces the
//! SwiftUI probes in `tests/fixtures/probe.json` were dumped with) through the public
//! `kit_ui::font::register_fonts`. Shared by the integration tests and examples via `#[path]`.

pub fn register() -> Result<(), String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fonts");
    let files: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ttf") || n.ends_with(".otf"))
        .collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    kit_ui::font::register_fonts(&dir, &files)
}
