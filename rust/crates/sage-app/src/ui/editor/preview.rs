//! Fixed-state editor views for the visual diff against the SwiftUI 1.1.0 editor (no web view, no
//! timers, no prefs): skeleton, ⌘J pill, inline AI bar / status / answer, «Применено», link panel
//! (URL + note mode), outline rail, empty and no-selection states. Rendered by the `editor` catalog
//! of `tools/sage-visual-diff` under the current `sage_design` palette.

use std::rc::Rc;
use std::sync::Arc;

use kit_ui::prelude::*;
use sage_core::markdown::Heading;
use sage_vault::RelPath;

use super::host::{EditorCallbacks, EditorDeps, EditorHost, EditorInit};
use super::inline_ai::InlineState;
use super::io::AppSched;
use super::link_insert::{LinkInsertModel, LinkMode};
use super::outline::Outline;
use super::view;

/// Editor content-area size used by the reference renders (1180×760 window − 246 sidebar − 44 titlebar).
pub const SURFACE: Size = Size { width: 934.0, height: 716.0 };

fn host(outline_open: bool) -> EditorHost {
    let h = EditorHost::with_sched(
        EditorDeps::default(),
        EditorCallbacks::default(),
        Rc::new(AppSched),
        EditorInit { outline_open, outline_width: 210.0, spellcheck: true },
    );
    h.0.ui.borrow_mut().ready_shown = true;
    h
}

fn surface(h: &EditorHost) -> View {
    view::surface_preview(h.0.clone())
}

/// `(name, size, view)` for every case.
pub fn cases() -> Vec<(&'static str, Size, View)> {
    let mut out: Vec<(&'static str, Size, View)> = Vec::new();

    let h = host(false);
    h.0.ui.borrow_mut().ready_shown = false;
    out.push(("editor_skeleton", SURFACE, surface(&h)));

    out.push(("editor_pill", SURFACE, surface(&host(false))));

    let h = host(false);
    h.0.inline.borrow_mut().cur = InlineState { bar_open: true, ..Default::default() };
    out.push(("ai_bar_open", SURFACE, surface(&h)));

    let h = host(false);
    h.0.inline.borrow_mut().cur = InlineState { bar_open: true, prompt: "перефразируй".into(), streaming: true, ..Default::default() };
    out.push(("ai_status_thinking", SURFACE, surface(&h)));

    let h = host(false);
    h.0.inline.borrow_mut().cur = InlineState { bar_open: true, error: true, ..Default::default() };
    out.push(("ai_status_error", SURFACE, surface(&h)));

    let h = host(false);
    h.0.inline.borrow_mut().cur = InlineState {
        bar_open: true,
        result: "**Итог встречи**\n\n- Запустить бету в пятницу\n- Обновить онбординг\n\nСледующий шаг — ревью дизайна.".into(),
        ..Default::default()
    };
    out.push(("ai_answer", SURFACE, surface(&h)));

    let h = host(false);
    h.0.ui.borrow_mut().show_applied = true;
    out.push(("ai_applied_toast", SURFACE, surface(&h)));

    let h = host(false);
    let mut m = LinkInsertModel::new("Текст", None);
    m.load(vec![]);
    h.0.ui.borrow_mut().link = Some(m);
    h.0.ui.borrow_mut().link_open = true;
    out.push(("link_panel_url", SURFACE, surface(&h)));

    let h = host(false);
    let mut m = LinkInsertModel::new("", None);
    m.mode = LinkMode::Note;
    m.load(["Reference/python-shpargalka.md", "Notes/todo.md", "Work/W/Meetings/2026-12-01.md"].iter().map(|p| RelPath::new(p).unwrap()).collect());
    m.query = String::new();
    h.0.ui.borrow_mut().link = Some(m);
    h.0.ui.borrow_mut().link_open = true;
    out.push(("link_panel_note", SURFACE, surface(&h)));

    let h = host(true);
    let heading = |id, level, text: &str| Heading { id, level, text: text.into(), line: id };
    *h.0.outline.borrow_mut() = Arc::new(Outline {
        generation: 1,
        headings: vec![heading(0, 1, "Планёрка"), heading(1, 2, "Задачи"), heading(2, 3, "Детали"), heading(3, 2, "Решения")],
        words: 342,
    });
    out.push(("outline_rail", Size::new(210.0, SURFACE.height), view::outline_rail_preview(h.0.clone())));

    out.push(("empty_vault", SURFACE, view::empty_preview(host(false).0.clone(), false)));
    out.push(("no_selection", SURFACE, view::empty_preview(host(false).0.clone(), true)));
    out
}
