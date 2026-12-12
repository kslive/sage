//! `SearchView.swift` 1:1 on kit-ui + sage-design. [`panel_body`] is the panel at a pinned state
//! (visual diff / bench); [`search_overlay`] is the live overlay bound to a [`SearchPalette`].

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key as L, t};
use sage_design::prelude::*;

use super::rank::{PaletteRow, RowKind};
use super::{labels, MAX_LIST_HEIGHT, SearchPalette};

/// Everything the panel shows, as plain data.
#[derive(Clone)]
pub struct PanelState {
    pub query: String,
    pub loading: bool,
    /// Rows on screen (recents for an empty query).
    pub rows: Rc<[PaletteRow]>,
    pub selected: usize,
}

/// Hover key of the ask row (row keys are vault paths, which never contain NUL).
pub(crate) const ASK_HOVER_KEY: &str = "\u{0}ask";

/// A result slot keeps its layers as the ranking changes. Actions and hover state still
/// refer to the current note/folder path, never a cached path for this position.
#[derive(Hash)]
pub(crate) enum RowId {
    Top,
    Row(usize),
    Ask,
}

pub(crate) fn row_id(rows: &[PaletteRow], i: usize) -> RowId {
    if i < rows.len() { RowId::Row(i) } else { RowId::Ask }
}

/// The window-wide overlay for the shell's root `ZStack`: nothing while closed; open = black 45 %
/// scrim (click closes) + the 600 pt panel 90 pt from the top, faded in/out with `SageMotion::fade`
/// (1.1.0 `.transition(.opacity)` + `.animation(SageMotion.fade, value: router.searchOpen)`).
pub fn search_overlay(palette: &SearchPalette) -> View {
    let open = palette.is_open();
    let content = open.then(|| {
        let (m, appear, disappear) = (palette.clone(), palette.clone(), palette.clone());
        let p = sage_design::tokens::palette();
        let st = PanelState { query: m.query(), loading: m.is_loading(), rows: m.rows(), selected: m.selected() };
        let close = m.clone();
        ZStack::new(views![
            Color::BLACK.opacity(0.45).ignores_safe_area().on_tap(move || close.close()),
            env_reader(move |env| {
                m.0.style.set(Some(labels::Style {
                    scale: env.display_scale, scheme: env.color_scheme(), title: p.tx, secondary: p.tx3,
                }));
                panel(&p, &st, Some(&m))
            }).width(labels::PANEL_WIDTH).padding_edges(Edges::TOP, 90.0),
        ])
        .alignment(Alignment::TOP)
        .on_appear(move || appear.did_appear())
        .on_disappear(move || disappear.did_disappear())
        .transition(Transition::opacity())
    });
    ZStack::new(views![content]).animation(SageMotion::fade(), open)
}

/// The panel at a fixed state, no interaction (visual diff, previews, bench baseline).
pub fn panel_body(p: &ThemePalette, st: &PanelState) -> View {
    panel(p, st, None)
}

fn panel(p: &ThemePalette, st: &PanelState, m: Option<&SearchPalette>) -> View {
    let p = *p;
    let list = list_content(&p, st, m);
    // Prepare the next row beyond the visible area. The scroll proxy can
    // also bring any later, unmaterialized keyboard target into view.
    let scroll = match m {
        Some(m) if !m.0.scrolling.get() => list.fixed_size_axes(false, true),
        Some(m) => {
            // The 420 pt cap and the header fit even at the minimum window
            // size. Measure the actual viewport once, including short pages,
            // rather than probing the same list at zero and unlimited height.
            ScrollView::vertical(list)
                .fit_content(MAX_LIST_HEIGHT)
                .lazy_margin(54.0)
                .reader(&m.0.scroll)
                .fixed_size_axes(false, true)
        }
        None => ScrollView::vertical(list).fit_content(MAX_LIST_HEIGHT).into_view(),
    };
    VStack::new(views![header(&p, st, m), scroll])
        .spacing(0.0)
        // The panel casts one stationary shadow. Applying it to the stack
        // also shadows the text field, progress arc and changing results.
        .background(RoundedRectangle::new(Radius::XL).fill(p.bg2).sage_elevation(&p))
        .overlay(RoundedRectangle::new(Radius::XL).stroke_border(p.bd2, 1.0))
}

fn key_chip(p: &ThemePalette, text: &str) -> View {
    Text::new(text)
        .font(sage_font(11.0, FontWeight::Regular))
        .foreground(p.tx3)
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 7.0)
        .overlay(RoundedRectangle::new(5.0).stroke_border(p.bd, 1.0))
}

fn header(p: &ThemePalette, st: &PanelState, m: Option<&SearchPalette>) -> View {
    let field = match m {
        Some(m) => {
            let (get, set) = (m.clone(), m.clone());
            let (up, down, esc, submit) = (m.clone(), m.clone(), m.clone(), m.clone());
            TextField::search("", Binding::new(move || get.query(), move |v| set.set_query(v)))
                .font(sage_font(16.0, FontWeight::Regular))
                .foreground(p.tx)
                // This is the only field in the modal. Giving it focus during
                // the first mount avoids a second render of every recent row.
                .focused(Binding::constant(true))
                .on_key_press(Key::UpArrow, move || {
                    up.move_selection(-1);
                    KeyPressResult::Handled
                })
                .on_key_press(Key::DownArrow, move || {
                    down.move_selection(1);
                    KeyPressResult::Handled
                })
                .on_key_press(Key::Escape, move || {
                    esc.close();
                    KeyPressResult::Handled
                })
                .on_submit(move || submit.submit())
                // SwiftUI's plain TextField takes the row's free width; kit sizes a field with an empty
                // placeholder to 0 under the ∞ probe, which would squeeze it to an equal share.
                .max_width_infinity()
        }
        // Pinned body: the field's text at the field's own height (SwiftUI's ImageRenderer cannot draw
        // AppKit-backed fields, so the reference uses the same stand-in).
        // An empty kit `Text` is an empty view (no frame), so the box is a clear fill carrying the text.
        None => {
            let font = sage_font(16.0, FontWeight::Regular);
            let h = kit_ui::appkit::text_field::field_line_height(&font);
            Color::CLEAR
                .height(h)
                .max_width_infinity()
                .overlay_aligned((!st.query.is_empty()).then(|| Text::new(&st.query).font(font).foreground(p.tx)), Alignment::LEADING)
        }
    };
    HStack::new(views![
        Image::system("magnifyingglass").font(Font::system(16.0, FontWeight::Regular)).foreground(p.tx3),
        sage_placeholder(field, t(L::SearchPlaceholder), st.query.is_empty())
            .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY).alignment(Alignment::LEADING)),
        key_chip(p, "ESC"),
    ])
    .spacing(11.0)
    .padding_edges(Edges::HORIZONTAL, 18.0)
    .padding_edges(Edges::VERTICAL, 15.0)
    .overlay_aligned(Rectangle::new().fill(p.bd).height(1.0), Alignment::BOTTOM)
}

fn heading(st: &PanelState) -> String {
    let key = if st.query.is_empty() {
        L::SearchRecent
    } else if st.loading {
        L::SearchSearching
    } else {
        L::SearchResults
    };
    t(key).to_uppercase()
}

fn list_content(p: &ThemePalette, st: &PanelState, m: Option<&SearchPalette>) -> View {
    let mut children: Vec<View> = Vec::with_capacity(8);
    children.push(
        HStack::new(views![
            Text::new(heading(st)).sage_type(SageTextStyle::Caption).foreground(p.tx3),
            // Live: CA loops (render server). Pinned body: 0° / shimmer phase 0 (visual diff).
            st.loading.then(|| if m.is_some() { sage_spinner(12.0, None) } else { sage_spinner_body(12.0, p.ac, 0.0) }),
        ])
        .spacing(7.0)
        .padding_edges(Edges::HORIZONTAL, 10.0)
        .padding_edges(Edges::VERTICAL, 6.0),
    );
    // Mount the skeleton once. Keep the existing rows in their slots during refinements.
    // The searching heading and spinner remain visible. Old targets can't be activated.
    if st.loading && m.is_some_and(|m| st.rows.is_empty() && m.page().received) {
        // Keep the compact empty state the same height while typing a
        // refinement. Four cold-start skeleton rows would make the panel
        // jump on every new character after a miss.
        let (a, b) = kit_ui::metrics::line_box(&sage_font(13.0, FontWeight::Regular));
        children.push(
            skeleton_bar(Some(96.0), 8.0, true)
                .height(a + b)
                .max_width_infinity()
                .padding(26.0),
        );
    } else if st.loading && (m.is_none() || st.rows.is_empty()) {
        children.extend((0..4).map(|i| skeleton_row(p, m.is_none()).id(("skeleton", i))));
    } else if !st.query.is_empty() && st.rows.is_empty() {
        children.push(
            Text::new(t(L::SearchNoResults))
                .font(sage_font(13.0, FontWeight::Regular))
                .foreground(p.tx3)
                .max_width_infinity()
                .padding(26.0),
        );
    } else {
        // Rows are built on demand (only those near the visible part of the 420 pt list).
        let selected = st.selected;
        let rows = st.rows.clone();
        let positions: Rc<[usize]> = (0..rows.len()).collect();
        let hovered = m.and_then(|m| m.0.hovered.get());
        let page = m.map(SearchPalette::page).filter(|page| Rc::ptr_eq(&page.rows, &rows));
        let style = m.and_then(|m| m.0.style.get());
        let (p, m) = (*p, m.cloned());
        children.push(ForEach::lazy(
            positions,
            |i: &usize| RowId::Row(*i),
            move |i: &usize| {
                let r = &rows[*i];
                let is_hovered = hovered.as_deref() == Some(r.path.as_str());
                let prepared = page.as_ref().and_then(|page| page.labels(style, *i));
                result_row(&p, r, selected == *i, is_hovered, m.as_ref(), prepared)
            },
        ));
    }
    children.push(
        Rectangle::new()
            .fill(p.bd)
            .height(1.0)
            .padding_edges(Edges::VERTICAL, 6.0)
            .padding_edges(Edges::HORIZONTAL, 4.0),
    );
    children.push(ask_row(p, st, m).id(RowId::Ask));
    if m.is_some_and(|m| !m.0.scrolling.get()) {
        // In a short list all rows are visible. Measure their real heights
        // immediately, including a snippet added to a former recent row.
        VStack::new(children).alignment(HAlign::Leading).spacing(2.0).padding(7.0).id(RowId::Top)
    } else {
        LazyVStack::new(children).alignment(HAlign::Leading).spacing(2.0).padding(7.0).id(RowId::Top)
    }
}

/// 1.1.0 `.hoverHighlight(color, radius:)` on a row button, hover tracked by the model (one state
/// for the list instead of one per row).
fn hover_row(content: View, key: String, color: Color, hovering: bool, m: &SearchPalette) -> View {
    let m = m.clone();
    // A fill only while hovered: a `.clear` fill would still cost a layer per row.
    content.background(hovering.then(|| RoundedRectangle::new(Radius::MD).fill(color))).on_hover(move |inside| m.set_hovered(&key, inside))
}

fn result_row(
    p: &ThemePalette, row: &PaletteRow, selected: bool, hovered: bool, m: Option<&SearchPalette>,
    prepared: Option<(View, Option<View>, View)>,
) -> View {
    let icon = match row.kind {
        RowKind::Note => "doc.text",
        RowKind::Folder => "folder",
    };
    let (title, snippet, folder) = prepared.unwrap_or_else(|| (
        Text::new(&row.title).font(sage_font(13.5, FontWeight::Medium)).foreground(p.tx).line_limit(Some(1)),
        (!row.snippet.is_empty()).then(|| Text::new(&row.snippet).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1))),
        Text::new(&row.folder).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3)
            .line_limit(Some(1)).truncation_mode(TruncationMode::Middle),
    ));
    let chip = folder
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .background(RoundedRectangle::new(Radius::XS).fill(p.bg3));
    // 2.0: the folder chip reveals the folder in the sidebar; ⌘↩ does it for the selected row.
    let chip = match m {
        Some(m) => {
            let (m, row_c) = (m.clone(), row.clone());
            let b = Button::new(move || m.reveal(&row_c), chip).button_style(ButtonStyle::Plain).into_view();
            if selected { b.keyboard_shortcut(KeyEquivalent::Key(Key::Return), Modifiers::COMMAND) } else { b }
        }
        None => chip,
    };
    let label = HStack::new(views![
        Image::system(icon).font(Font::system(15.0, FontWeight::Regular)).foreground(p.tx2).width(22.0),
        // The text column owns the remaining width. Reserve the same trailing
        // gap as the old spacer without probing every label at zero and ∞.
        VStack::new(views![title, snippet])
            .alignment(HAlign::Leading)
            .spacing(2.0)
            .padding_edges(Edges::TRAILING, 21.0)
            .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY).alignment(Alignment::LEADING)),
        chip,
    ])
    .spacing(13.0)
    .padding_edges(Edges::HORIZONTAL, 11.0)
    .padding_edges(Edges::VERTICAL, 11.0)
    .content_shape(Rectangle::new())
    .background(selected.then(|| RoundedRectangle::new(Radius::MD).fill(p.bgh)));
    match m {
        Some(m) => {
            let (m2, row) = (m.clone(), row.clone());
            let key = row.path.as_str().to_owned();
            let button = Button::new(move || m2.activate(&row), label).button_style(ButtonStyle::Plain).into_view();
            hover_row(button, key, p.bgh, hovered, m)
        }
        None => label,
    }
}

fn skeleton_row(p: &ThemePalette, pinned: bool) -> View {
    let shimmering = if pinned { skeleton_bar_at(p, Some(200.0), 9.0, 0.0) } else { skeleton_bar(Some(200.0), 9.0, true) };
    HStack::new(views![
        skeleton_bar(Some(18.0), 18.0, false),
        VStack::new(views![shimmering, skeleton_bar(Some(320.0), 8.0, false)])
            .alignment(HAlign::Leading)
            .spacing(6.0),
        Spacer::new(),
    ])
    .spacing(13.0)
    .padding(11.0)
}

fn ask_row(p: &ThemePalette, st: &PanelState, m: Option<&SearchPalette>) -> View {
    // Keep the footer one line tall while recents are still on screen.
    // A second line here would grow the panel, only to move the footer
    // again when the first results arrive.
    let recents = st.loading && m.is_some_and(|m| Rc::ptr_eq(&st.rows, &m.0.recent.get().rows));
    let label_text = if st.query.is_empty() {
        t(L::SearchAskSub).to_owned()
    } else {
        format!("{}: «{}»", t(L::SearchAskPrefix), st.query)
    };
    let selected = st.selected == st.rows.len();
    let label = HStack::new(views![
        spark_mark(15.0, p.ac).width(22.0),
        VStack::new(views![
            Text::new(label_text).font(sage_font(13.5, FontWeight::Medium)).foreground(p.ac).line_limit(Some(1)),
            (!st.query.is_empty() && !recents)
                .then(|| Text::new(t(L::SearchAskSub)).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1))),
        ])
        .alignment(HAlign::Leading)
        .spacing(2.0)
        .padding_edges(Edges::TRAILING, 21.0)
        .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY).alignment(Alignment::LEADING)),
        key_chip(p, "↵"),
    ])
    .spacing(13.0)
    .padding(11.0)
    .content_shape(Rectangle::new())
    .background(selected.then(|| RoundedRectangle::new(Radius::MD).fill(p.acs)));
    match m {
        Some(m) => {
            let m2 = m.clone();
            let button = Button::new(move || m2.ask(), label).button_style(ButtonStyle::Plain).into_view();
            let hovered = m.0.hovered.with(|h| h.as_deref() == Some(ASK_HOVER_KEY));
            hover_row(button, ASK_HOVER_KEY.to_owned(), p.acs, hovered, m)
        }
        None => label,
    }
}
