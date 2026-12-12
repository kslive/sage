//! Fixed-state shell views for the visual diff against the SwiftUI 1.1.0 shell (no model, no vault, no
//! prefs): the sidebar column (switcher, nav, FILES header, rows in every look, footer), the empty-vault
//! sidebar, row AI states and the titlebar (note / collapsed path + «Copied» / no note). Rendered by the
//! `shell` catalog of `tools/sage-visual-diff` under the current `sage_design` palette, paired 1:1 with
//! `tools/swiftui-ref-sage/Sources/ShellCases.swift`.
//!
//! Replaced on both sides like the search/editor catalogs: the header `Menu`s (NSPopUpButton, not drawn
//! by `ImageRenderer`) → their SF Symbol label in the 24 pt slot; the tree `ScrollView` → its rows.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::tasks::AITaskPhase;
use sage_core::theme::AppTheme;
use sage_design::tokens::palette;

use super::sidebar::{
    RowLook, engine_label, footer_view, nav_section_view, row_visual, sidebar_column, tree_header_view, workspace_switcher_view,
};
use super::titlebar::{Crumb, TitlebarActions, TitlebarLook, collapsed_crumbs, titlebar_view};

/// Sidebar column (1.1.0 default width 246, 1180×760 window).
pub const SIDEBAR: Size = Size { width: 246.0, height: 600.0 };
/// Main-column titlebar (1180 − 246 wide).
pub const TITLEBAR: Size = Size { width: 934.0, height: 44.0 };
/// Rows in AI states.
pub const ROWS: Size = Size { width: 246.0, height: 150.0 };

fn noop() -> Rc<dyn Fn()> {
    Rc::new(|| {})
}

fn look(display: &'static str, depth: u16, is_folder: bool, count: u32) -> RowLook<'static> {
    RowLook { display, depth, is_folder, expanded: false, selected: false, phase: None, count, hovering: false, renaming: false }
}

/// Rows of `looks` as the tree lays them out (`LazyVStack(spacing: 1)`, 8 pt sides and bottom).
fn rows(looks: &[RowLook<'static>]) -> View {
    let p = palette();
    VStack::new(looks.iter().map(|l| row_visual(&p, l, None, &noop, &noop)).collect())
        .spacing(1.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .padding_edges(Edges::BOTTOM, 8.0)
}

/// A header `Menu`'s face: its SF Symbol label in the 24 pt slot.
fn menu_face(symbol: &str, size: f64) -> View {
    let p = palette();
    Image::system(symbol).font(Font::system(size, FontWeight::Medium)).foreground(p.tx3).frame(FrameSpec::fixed(24.0, 24.0))
}

fn sidebar_with(rows_view: Option<View>, chat_active: bool) -> View {
    let p = palette();
    let tree = VStack::new(views![
        tree_header_view(&p, menu_face("arrow.up.arrow.down", 12.0), menu_face("plus", 13.0)),
        rows_view,
        Spacer::new(),
    ])
    .spacing(0.0);
    sidebar_column(
        &p,
        28.0,
        workspace_switcher_view(&p, "Notes", "~/Notes", || {}),
        nav_section_view(&p, chat_active, None, || {}, || {}),
        tree.max_height_infinity(),
        footer_view(&p, engine_label(&p, "Qwen3.5 4B", false), || {}),
    )
    .frame(FrameSpec::fixed(SIDEBAR.width, SIDEBAR.height))
}

fn titlebar(sidebar_open: bool, segs: &[&str], copy: Option<bool>, theme: AppTheme) -> View {
    let p = palette();
    let segs: Vec<String> = segs.iter().map(|s| (*s).to_owned()).collect();
    let crumbs: Vec<Crumb> = collapsed_crumbs(&segs);
    let look = TitlebarLook { sidebar_open, crumbs, copy, crumb_hover: false, theme };
    let actions = TitlebarActions { toggle_sidebar: noop(), copy_path: noop(), cycle_theme: noop(), crumb_hover: Rc::new(|_| {}) };
    titlebar_view(&p, &look, None, &actions).frame(FrameSpec::fixed(TITLEBAR.width, TITLEBAR.height))
}

/// `(name, size, view)` for every case.
pub fn cases() -> Vec<(&'static str, Size, View)> {
    let tree = [
        RowLook { expanded: true, ..look("Projects", 0, true, 12) },
        RowLook { selected: true, ..look("Roadmap", 1, false, 0) },
        RowLook { hovering: true, ..look("Ideas", 1, false, 0) },
        look("Archive", 1, true, 3),
        look("Meeting notes", 2, false, 0),
        look("Inbox", 0, true, 4),
        look("Daily", 0, true, 0),
        look("Readme", 0, false, 0),
    ];
    let ai = [
        RowLook { phase: Some(AITaskPhase::ReadyUnread), ..look("Research", 0, true, 7) },
        RowLook { phase: Some(AITaskPhase::Error), ..look("Draft", 1, false, 0) },
        RowLook { phase: Some(AITaskPhase::Error), hovering: true, ..look("Plan", 1, false, 0) },
        RowLook { hovering: true, ..look("Archive", 0, true, 3) },
    ];
    vec![
        ("shell_sidebar", SIDEBAR, sidebar_with(Some(rows(&tree)), false)),
        ("shell_sidebar_empty", SIDEBAR, sidebar_with(None, true)),
        (
            "shell_rows_ai",
            ROWS,
            rows(&ai).frame(FrameSpec::fixed(ROWS.width, ROWS.height).alignment(Alignment::TOP)).background(palette().bg1),
        ),
        ("shell_titlebar_note", TITLEBAR, titlebar(true, &["Notes", "Projects", "Roadmap"], Some(false), AppTheme::Dark)),
        (
            "shell_titlebar_deep",
            TITLEBAR,
            titlebar(false, &["Notes", "Work", "2026", "Q3", "Planning", "Roadmap"], Some(true), AppTheme::Light),
        ),
        ("shell_titlebar_empty", TITLEBAR, titlebar(true, &["Notes", "Editor"], None, AppTheme::Auto)),
    ]
}
