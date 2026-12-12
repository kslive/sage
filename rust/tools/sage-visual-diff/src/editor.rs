//! Editor chrome cases (W15), paired 1:1 with `rust/tools/swiftui-ref-sage/Sources/EditorCases.swift`:
//! `sage_app::ui::editor::preview::cases()` (skeleton, ⌘J pill, inline AI bar / status / answer, «Applied»,
//! link panel, outline rail, empty states) at the same forced states, en strings, dark + light green.

use kit_visual_diff::Case;
use sage_app::ui::editor::preview;
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;

/// Case names in `preview::cases()` order; the outline rail is 210 wide, the rest the editor surface.
const NAMES: [&str; 12] = [
    "editor_skeleton",
    "editor_pill",
    "ai_bar_open",
    "ai_status_thinking",
    "ai_status_error",
    "ai_answer",
    "ai_applied_toast",
    "link_panel_url",
    "link_panel_note",
    "outline_rail",
    "empty_vault",
    "no_selection",
];

pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for dark in [true, false] {
        for name in NAMES {
            let p = if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) };
            let width = if name == "outline_rail" { 210.0 } else { preview::SURFACE.width };
            let build = move || {
                set_palette(p);
                set_language(AppLanguage::En);
                // The preview views read the palette while being built: build them under `p`.
                preview::cases().into_iter().find(|(n, _, _)| *n == name).map(|(_, _, v)| v).expect("editor preview case")
            };
            out.push(Case::new(format!("{name}__{}_green", if dark { "d" } else { "l" }), width, preview::SURFACE.height, build).scheme(p.scheme()));
        }
    }
    out
}
