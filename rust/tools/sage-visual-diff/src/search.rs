//! Search palette cases (W04), paired 1:1 with `rust/tools/swiftui-ref-sage/Sources/SearchCases.swift`:
//! `sage_app::ui::search::panel_body` (600 pt panel, 30 pt from the top-left) at the same forced
//! states, en strings, dark + light green.

use std::rc::Rc;

use kit_ui::prelude::*;
use kit_visual_diff::Case;
use sage_app::ui::search::{PanelState, PaletteRow, RowKind, panel_body};
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;
use sage_vault::RelPath;

fn row(path: &str, snippet: &str, folder: &str) -> PaletteRow {
    let path = RelPath::new(path).expect("rel path");
    PaletteRow { kind: RowKind::Note, title: path.stem().to_owned(), path, folder: folder.to_owned(), snippet: snippet.to_owned() }
}

/// `(base, height, state)` in SearchCases.swift order; width 660.
fn states() -> Vec<(&'static str, f64, PanelState)> {
    let recent: Rc<[PaletteRow]> = Rc::from(vec![row("b.md", "", "/"), row("a.md", "", "/")]);
    let results: Rc<[PaletteRow]> =
        Rc::from(vec![row("a.md", "…A all about git and commits…", "/"), row("Work/Roadmap.md", "no keyword here", "Work")]);
    let none: Rc<[PaletteRow]> = Rc::from(Vec::new());
    vec![
        ("search_recent", 460.0, PanelState { query: String::new(), loading: false, rows: recent, selected: 0 }),
        ("search_results", 460.0, PanelState { query: "git".into(), loading: false, rows: results, selected: 1 }),
        ("search_loading", 520.0, PanelState { query: "git".into(), loading: true, rows: none.clone(), selected: 0 }),
        ("search_empty", 360.0, PanelState { query: "zzzz".into(), loading: false, rows: none, selected: 0 }),
    ]
}

pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for dark in [true, false] {
        for (base, h, st) in states() {
            let p = if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) };
            let name = format!("{base}__{}_green", if dark { "d" } else { "l" });
            let build = move || {
                set_palette(p);
                set_language(AppLanguage::En);
                panel_body(&p, &st).width(600.0).padding(30.0)
            };
            out.push(Case::new(name, 660.0, h, build).scheme(p.scheme()));
        }
    }
    out
}
