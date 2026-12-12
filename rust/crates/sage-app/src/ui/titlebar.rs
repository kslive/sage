//! `TitlebarView` (`AppShellFeature/Sources/TitlebarView.swift`): 44 pt bar over the main column with a
//! bottom hairline — 68 pt traffic-light spacer when the sidebar is hidden, sidebar toggle (⌘S), breadcrumbs
//! (workspace / folders / note; > 4 segments collapse the middle into «…» with a tooltip), copy-path button
//! (`<relative/path.md>` → «✓ Copied» for 1.5 s), the editor's titlebar controls (outline toggle, W15) and the
//! theme cycle button (toast «🎨 Theme: X»). The 1.1.0 A | B variant switch is replaced by the outline toggle.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_design::prelude::*;
use sage_design::tokens::{Radius, SageViewExt, ThemePalette, palette};
use sage_design::typography::sage_font;
use sage_vault::RelPath;

use crate::model::{AppModel, AppView, SIDEBAR_MAX};

/// Slide the leading controls on a single layer. Extend the clipping rectangle
/// toward the tree so a reversal can still travel the full sidebar width. Its
/// trailing edge stays fixed before the stationary controls, even for long text.
pub(super) fn sliding_navigation(nav: impl IntoView, open: bool, motion: Option<Animation>) -> View {
    nav.slide_x(open, motion)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .padding_edges(Edges::LEADING, SIDEBAR_MAX)
        .clipped()
        .padding_edges(Edges::LEADING, -SIDEBAR_MAX)
}

/// Titlebar height.
pub const HEIGHT: f64 = 44.0;
/// Copied-state duration.
pub const COPIED_SECONDS: f64 = 1.5;

/// One breadcrumb segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub tooltip: Option<String>,
}

/// `crumbSegments`: workspace + folders + note name (no `.md`); without a note: workspace + «Editor».
pub fn crumb_segments(workspace: &str, note: Option<&RelPath>) -> Vec<String> {
    let Some(note) = note else { return vec![workspace.to_owned(), t(Key::NavEditor).to_owned()] };
    let mut out = vec![workspace.to_owned()];
    if let Some(parent) = note.parent() {
        out.extend(parent.segments().map(str::to_owned));
    }
    let name = note.name();
    out.push(name.strip_suffix(".md").unwrap_or(name).to_owned());
    out
}

/// `collapsedCrumbs`: more than 4 segments → first, «…» (tooltip = hidden middle), last two.
pub fn collapsed_crumbs(segs: &[String]) -> Vec<Crumb> {
    if segs.len() <= 4 {
        return segs.iter().map(|s| Crumb { label: s.clone(), tooltip: None }).collect();
    }
    let hidden = segs[1..segs.len() - 2].join(" / ");
    let mut out = vec![Crumb { label: segs[0].clone(), tooltip: None }, Crumb { label: "…".into(), tooltip: Some(hidden) }];
    out.extend(segs[segs.len() - 2..].iter().map(|s| Crumb { label: s.clone(), tooltip: None }));
    out
}

/// Pasteboard text of «Copy path»: `<relative/path.md>`.
pub fn copied_path_text(note: &RelPath) -> String {
    format!("<{}>", note.as_str())
}

fn theme_symbol(mode: sage_core::theme::AppTheme) -> &'static str {
    match mode {
        sage_core::theme::AppTheme::Dark => "moon.fill",
        sage_core::theme::AppTheme::Light => "sun.max.fill",
        sage_core::theme::AppTheme::Auto => "circle.lefthalf.filled",
    }
}

/// Workspace name shown in the sidebar switcher and the first crumb (`workspaceName`).
pub fn workspace_name(model: &AppModel) -> String {
    model
        .vault_root
        .get()
        .and_then(|r| r.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| sage_core::APP_NAME.to_owned())
}

/// What the titlebar shows (its inputs + `@State crumbHover / pathCopied`), for [`titlebar_view`].
#[derive(Clone, Debug)]
pub struct TitlebarLook {
    pub sidebar_open: bool,
    pub crumbs: Vec<Crumb>,
    /// Copy-path button (a note is open): `Some(copied)`.
    pub copy: Option<bool>,
    pub crumb_hover: bool,
    pub theme: sage_core::theme::AppTheme,
}

/// Titlebar button actions.
pub struct TitlebarActions {
    pub toggle_sidebar: Rc<dyn Fn()>,
    pub copy_path: Rc<dyn Fn()>,
    pub cycle_theme: Rc<dyn Fn()>,
    pub crumb_hover: Rc<dyn Fn(bool)>,
}

/// `TitlebarView.body` at `look`; `editor_controls` = the editor's titlebar slot (outline toggle).
pub fn titlebar_view(p: &ThemePalette, look: &TitlebarLook, editor_controls: Option<View>, actions: &TitlebarActions) -> View {
    let n = look.crumbs.len();
    // `breadcrumb`'s `.font(.sage(12.5))` covers the «/» separators too.
    let crumbs: Vec<View> = look
        .crumbs
        .iter()
        .enumerate()
        .flat_map(|(i, c)| {
            let last = i + 1 == n;
            let sep = (i > 0).then(|| Text::new("/").font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx3).into_view());
            let label = Text::new(c.label.as_str())
                .font(sage_font(12.5, if last { FontWeight::Medium } else { FontWeight::Regular }))
                .foreground(if last { p.tx } else { p.tx3 })
                .line_limit(Some(1))
                .help(c.tooltip.as_deref().unwrap_or(&c.label));
            [sep, Some(label)]
        })
        .flatten()
        .collect();
    let copy_button = look.copy.map(|copied| {
        let label = if copied {
            HStack::new(views![
                glyph_icon(SageGlyph::Check, 12.0, p.ac),
                Text::new(t(Key::AppCopied)).font(sage_font(11.5, FontWeight::Medium)).foreground(p.ac),
            ])
            .spacing(5.0)
            .padding_edges(Edges::HORIZONTAL, 8.0)
            .height(24.0)
            .background(RoundedRectangle::new(Radius::XS).fill(p.acs))
        } else {
            glyph_icon(SageGlyph::Copy, 13.0, if look.crumb_hover { p.tx } else { p.tx3 })
                .frame(FrameSpec::fixed(24.0, 24.0))
                .background(RoundedRectangle::new(Radius::XS).fill(if look.crumb_hover { p.bgh } else { Color::CLEAR }))
        };
        let copy = actions.copy_path.clone();
        Button::new(move || copy(), label).button_style(ButtonStyle::Plain).help(t(Key::AppCopyPath))
    });
    let hover = actions.crumb_hover.clone();
    let breadcrumb = HStack::new({
        let mut v = crumbs;
        v.extend(copy_button);
        v
    })
    .spacing(6.0)
    .on_hover(move |h| hover(h));
    let (toggle, cycle) = (actions.toggle_sidebar.clone(), actions.cycle_theme.clone());
    let nav = HStack::new(views![
        Button::new(move || toggle(), Image::system("sidebar.left").font(Font::system(15.0, FontWeight::Regular)).foreground(p.tx2))
            .button_style(ButtonStyle::Plain)
            .help(&format!("{} ⌘S", t(Key::MenuToggleSidebar))),
        breadcrumb,
    ])
    .spacing(10.0);
    let motion = (!kit_platform::workspace::reduce_motion()).then(|| SageMotion::pane(look.sidebar_open));
    HStack::new(views![
        (!look.sidebar_open).then(|| Color::CLEAR.frame(FrameSpec::fixed(68.0, 1.0))),
        sliding_navigation(nav, look.sidebar_open, motion),
        editor_controls,
        Button::new(
            move || cycle(),
            Image::system(theme_symbol(look.theme))
                .font(sage_font(14.0, FontWeight::Regular))
                .foreground(p.tx2)
                .frame(FrameSpec::fixed(30.0, 30.0))
                .overlay(RoundedRectangle::new(Radius::SM).stroke_border(p.bd, 1.0))
                .content_shape(Rectangle::new()),
        )
        .button_style(ButtonStyle::Plain)
        // `.hoverHighlight(palette.bgh)`: default radius `Radius.sm`.
        .hover_highlight(p.bgh, Radius::SM)
        .help(t(Key::MenuCycleTheme)),
    ])
    .spacing(10.0)
    .padding_edges(Edges::HORIZONTAL, 12.0)
    .height(HEIGHT)
    .max_width_infinity()
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::BOTTOM)
}

pub fn titlebar(model: &Rc<AppModel>) -> View {
    let model = model.clone();
    stateful(move |scope| {
        let p = palette();
        let crumb_hover = scope.state(|| false);
        let copied = scope.state(|| false);
        let timer = scope.retained(|| std::cell::RefCell::new(None::<Timer>));
        let note = model.router.selected.get();
        let look = TitlebarLook {
            sidebar_open: model.router.sidebar_open.get(),
            crumbs: collapsed_crumbs(&crumb_segments(&workspace_name(&model), note.as_ref())),
            copy: note.is_some().then(|| copied.get()),
            crumb_hover: crumb_hover.get(),
            theme: model.theme.get().mode,
        };
        let editor_controls = (model.router.view.get() == AppView::Editor && note.is_some())
            .then(|| model.screens.borrow().titlebar_editor.clone())
            .flatten()
            .map(|f| f());
        let (m_side, m_theme) = (Rc::downgrade(&model), Rc::downgrade(&model));
        let hover = crumb_hover.clone();
        let actions = TitlebarActions {
            toggle_sidebar: Rc::new(move || {
                if let Some(m) = m_side.upgrade() {
                    m.toggle_sidebar();
                }
            }),
            copy_path: Rc::new(move || {
                let Some(note) = &note else { return };
                kit_platform::pasteboard::set_string(&copied_path_text(note));
                with_animation(Animation::spring(0.3, 0.8), || copied.set(true));
                let c = copied.clone();
                *timer.borrow_mut() = Some(Timer::once(COPIED_SECONDS, move || {
                    with_animation(Animation::spring(0.3, 0.8), || c.set(false));
                }));
            }),
            cycle_theme: Rc::new(move || {
                if let Some(m) = m_theme.upgrade() {
                    m.cycle_theme(true);
                }
            }),
            crumb_hover: Rc::new(move |h| with_animation(Animation::ease_out(0.14), || hover.set(h))),
        };
        titlebar_view(&p, &look, editor_controls, &actions)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rp(s: &str) -> RelPath {
        RelPath::new(s).unwrap()
    }

    #[test]
    fn crumbs_and_collapse() {
        assert_eq!(crumb_segments("V", Some(&rp("a.md"))), ["V", "a"]);
        assert_eq!(crumb_segments("V", Some(&rp("Work/U/Meetings/2026-01-02.md"))), ["V", "Work", "U", "Meetings", "2026-01-02"]);
        let segs = crumb_segments("V", Some(&rp("Work/U/Meetings/2026-01-02.md")));
        let c = collapsed_crumbs(&segs);
        assert_eq!(c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["V", "…", "Meetings", "2026-01-02"]);
        assert_eq!(c[1].tooltip.as_deref(), Some("Work / U"));
        assert_eq!(collapsed_crumbs(&crumb_segments("V", Some(&rp("A/B/c.md")))).len(), 4);
        assert_eq!(copied_path_text(&rp("A/b c.md")), "<A/b c.md>");
    }
}
