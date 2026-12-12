//! Shell cases (W14), paired 1:1 with `rust/tools/swiftui-ref-sage/Sources/ShellCases.swift`:
//! `sage_app::ui::shell_preview::cases()` (sidebar column with every row look, empty-vault sidebar, row
//! AI states, titlebar with a note / collapsed path + «Copied» / no note) at the same forced states, en
//! strings, dark + light green.

use kit_visual_diff::Case;
use sage_app::ui::shell_preview;
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;

/// Case names in `shell_preview::cases()` order.
const NAMES: [&str; 6] =
    ["shell_sidebar", "shell_sidebar_empty", "shell_rows_ai", "shell_titlebar_note", "shell_titlebar_deep", "shell_titlebar_empty"];

pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for dark in [true, false] {
        for name in NAMES {
            let p = if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) };
            set_palette(p);
            let size = shell_preview::cases().into_iter().find(|(n, _, _)| *n == name).map(|(_, s, _)| s).expect("shell preview case");
            let build = move || {
                set_palette(p);
                set_language(AppLanguage::En);
                // The preview views read the palette while being built: build them under `p`.
                shell_preview::cases().into_iter().find(|(n, _, _)| *n == name).map(|(_, _, v)| v).expect("shell preview case")
            };
            out.push(Case::new(format!("{name}__{}_green", if dark { "d" } else { "l" }), size.width, size.height, build).scheme(p.scheme()));
        }
    }
    out
}
