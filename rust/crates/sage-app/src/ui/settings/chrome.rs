//! Card chrome and controls of the Settings redesign (concept B «Вкладки сверху», approved mockup
//! `docs/rust-port/mockups/settings/concept-b.html` + `common.css`). Shared with SageEngines'
//! `EngineSettingsSection` (the ИИ cards) and the speech rows, so every Settings card, row and model
//! row has one look. Metrics are the mockup's CSS values (pt = px).
//!
//! Main thread only; every builder reads the current palette (`sage_design::tokens::palette`).

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_design::prelude::*;

use super::glyphs::{Glyph, glyph};

/// General Sans at `size` / `weight` (`font: <weight> <size>px "General Sans"`).
pub fn ui_font(size: f64, weight: FontWeight) -> Font {
    sage_font(size, weight)
}

/// Cabinet Grotesk Bold (tile letters «Q», «DS», the About wordmark).
pub fn display_font(size: f64) -> Font {
    SageFontFamily::font(SageFontFamily::DISPLAY, size, FontWeight::Bold)
}

/// Horizontal padding of everything inside a card (`.ch`, `.r`, `.subh`, `.more` …).
pub const CARD_PAD_X: f64 = 18.0;
/// Card corner radius (`.card { border-radius: 14px }`).
pub const CARD_RADIUS: f64 = 14.0;
/// The mockup's body `line-height` (`body { line-height: 1.45 }`); `.r .s` and `.m .d` use 1.4.
pub const BODY_LH: f64 = 1.45;

/// The mockup's CSS `line-height` on one General Sans text of `size`/`weight`: each line is
/// `factor` × `size` tall instead of the font's own line box — half the extra leading above and
/// below the text, the full extra between its lines (CSS half-leading). Without it every row is
/// 3–5 pt shorter than the mockup.
pub fn css_lh(v: impl IntoView, size: f64, weight: FontWeight, factor: f64) -> View {
    css_lh_font(v, &ui_font(size, weight), factor)
}

/// [`css_lh`] for any font (mono hashes, the display wordmark).
pub fn css_lh_font(v: impl IntoView, font: &Font, factor: f64) -> View {
    let (above, below) = kit_ui::metrics::line_box(font);
    let extra = (font.size * factor - above - below).max(0.0);
    v.into_view().line_spacing(extra).padding_edges(Edges::VERTICAL, extra / 2.0)
}

/// One child of a [`card`]. Hairlines separate children (`.card > * + * { border-top }`) except
/// right after a [`card_head`] or a [`sub_head`] (`.ch + *`, `.subh + *`).
pub enum CardItem {
    Head(View),
    Sub(View),
    Row(View),
}

impl From<View> for CardItem {
    fn from(v: View) -> CardItem {
        CardItem::Row(v)
    }
}

impl CardItem {
    pub fn row(v: impl IntoView) -> CardItem {
        CardItem::Row(v.into_view())
    }
}

fn hairline() -> View {
    Rectangle::new().fill(palette().bd).height(1.0)
}

fn stack_items(items: Vec<CardItem>) -> View {
    // The local model catalogue spans multiple screens. Preserve the exact
    // positions of the cloud fields below it, even when Qwen3 is expanded.
    let grouped = items.iter().any(|item| matches!(item, CardItem::Sub(_)));
    let mut out = Vec::with_capacity(items.len() * 2);
    let mut separate = false;
    for item in items {
        let (view, sep_after) = match item {
            CardItem::Head(v) | CardItem::Sub(v) => (v, false),
            CardItem::Row(v) => (v, true),
        };
        // A row is followed by a hairline (`.card > * + *`), a head/sub is not (`.ch + *`, `.subh + *`).
        if separate {
            out.push(hairline());
        }
        out.push(view);
        separate = sep_after;
    }
    let rows = VStack::new(out).alignment(HAlign::Leading).spacing(0.0);
    let rows = if grouped { rows.mount_visible_rows() } else { rows };
    rows.max_width_infinity()
}

/// `.card`: `bg1` fill, 1 pt `bd` border, radius 14, hairlines between rows.
pub fn card(items: Vec<CardItem>) -> View {
    let p = palette();
    stack_items(items)
        .background(RoundedRectangle::new(CARD_RADIUS).fill(p.bg1))
        .overlay(RoundedRectangle::new(CARD_RADIUS).stroke_border(p.bd, 1.0).allows_hit_testing(false))
        .clip_shape(RoundedRectangle::new(CARD_RADIUS))
}

/// `.card.dash`: transparent, dashed `bd2` border (Git «Подключите Git»).
pub fn dashed_card(items: Vec<CardItem>) -> View {
    let p = palette();
    let dash = StrokeStyle { dash: vec![6.0, 4.0], ..StrokeStyle::width(1.0) };
    stack_items(items).overlay(RoundedRectangle::new(CARD_RADIUS).inset(0.5).stroke(p.bd2, dash).allows_hit_testing(false))
}

/// `.ch`: card title (14 semibold, one line) + optional subtitle (12 `tx3`), padding 16/18/6.
pub fn card_head(title: &str, sub: Option<&str>) -> CardItem {
    let p = palette();
    let v = VStack::new(views![
        css_lh(Text::new(title).font(ui_font(14.0, FontWeight::Semibold)).foreground(p.tx).fixed_size(), 14.0, FontWeight::Semibold, BODY_LH),
        sub.map(|s| {
            css_lh(
                Text::new(s).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx3).fixed_size_axes(false, true),
                12.0,
                FontWeight::Regular,
                BODY_LH,
            )
        }),
    ])
    .alignment(HAlign::Leading)
    .spacing(2.0)
    .padding_insets(EdgeInsets { top: 16.0, leading: CARD_PAD_X, bottom: 6.0, trailing: CARD_PAD_X })
    .max_width_infinity_leading();
    CardItem::Head(v)
}

/// `.subh`: caps caption (11 semibold, tracking .44, `tx3`) + optional note (11.5 `tx3`), padding 12/18/4.
pub fn sub_head(caps: &str, note: Option<&str>) -> CardItem {
    let p = palette();
    let v = HStack::new(views![
        css_lh(
            Text::new(caps)
                .font(ui_font(11.0, FontWeight::Semibold))
                .tracking(0.44)
                .text_case(Some(TextCase::Uppercase))
                .foreground(p.tx3)
                .fixed_size(),
            11.0,
            FontWeight::Semibold,
            BODY_LH,
        ),
        note.map(|n| {
            css_lh(
                Text::new(n).font(ui_font(11.5, FontWeight::Regular)).foreground(p.tx3).fixed_size_axes(false, true),
                11.5,
                FontWeight::Regular,
                BODY_LH,
            )
        }),
    ])
    .alignment(VAlign::FirstTextBaseline)
    .spacing(8.0)
    .padding_insets(EdgeInsets { top: 12.0, leading: CARD_PAD_X, bottom: 4.0, trailing: CARD_PAD_X })
    .max_width_infinity_leading();
    CardItem::Sub(v)
}

/// Title + optional description column of a row (`.r .tx`).
pub fn row_text(title: &str, sub: Option<&str>) -> View {
    let p = palette();
    VStack::new(views![
        css_lh(Text::new(title).font(ui_font(13.5, FontWeight::Medium)).foreground(p.tx).fixed_size(), 13.5, FontWeight::Medium, BODY_LH),
        sub.map(|s| {
            css_lh(
                Text::new(s).font(ui_font(11.5, FontWeight::Regular)).foreground(p.tx3).fixed_size_axes(false, true),
                11.5,
                FontWeight::Regular,
                1.4,
            )
        }),
    ])
    .alignment(HAlign::Leading)
    .spacing(2.0)
    .into_view()
}

/// `.r`: title/description on the left, control on the right, padding 13/18, gap 14.
pub fn row(title: &str, sub: Option<&str>, trailing: impl IntoView) -> View {
    HStack::new(views![row_text(title, sub), Spacer::min_length(0.0), trailing.into_view().fixed_size()])
        .alignment(VAlign::Center)
        .spacing(14.0)
        .padding_edges(Edges::VERTICAL, 13.0)
        .padding_edges(Edges::HORIZONTAL, CARD_PAD_X)
        .max_width_infinity_leading()
}

/// `.r.stack`: the control under the text (wide segmented controls), gap 10.
pub fn stack_row(title: &str, sub: Option<&str>, content: impl IntoView) -> View {
    VStack::new(views![row_text(title, sub), content])
        .alignment(HAlign::Leading)
        .spacing(10.0)
        .padding_edges(Edges::VERTICAL, 13.0)
        .padding_edges(Edges::HORIZONTAL, CARD_PAD_X)
        .max_width_infinity_leading()
}

/// `.pad`: free content with the row padding (13/18).
pub fn pad(content: impl IntoView) -> View {
    content
        .padding_edges(Edges::VERTICAL, 13.0)
        .padding_edges(Edges::HORIZONTAL, CARD_PAD_X)
        .max_width_infinity_leading()
}

/// `.more`: «Ещё 5 моделей Qwen3 ›» (12.5 `tx2`, padding 11/18).
pub fn more_row(label: &str, action: impl Fn() + 'static) -> View {
    let p = palette();
    Button::new(
        action,
        HStack::new(views![
            css_lh(Text::new(label).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx2).fixed_size(), 12.5, FontWeight::Regular, BODY_LH),
            glyph(Glyph::ChevronRight, 12.0, 1.4, p.tx2),
            Spacer::min_length(0.0),
        ])
        .spacing(6.0)
        .padding_edges(Edges::VERTICAL, 11.0)
        .padding_edges(Edges::HORIZONTAL, CARD_PAD_X)
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
}

// ── model row (`.r.m`) ─────────────────────────────────────────────────────────────────────────

/// Content of a model row tile.
#[derive(Clone, Debug)]
pub enum Tile {
    /// «Q», «G», «DS» in Cabinet Grotesk.
    Letters(String),
    Glyph(Glyph),
}

/// The status line under a model description.
#[derive(Clone, Debug)]
pub struct Status {
    pub text: String,
    /// `.err-t` colour.
    pub error: bool,
}

/// One model row (local LLM rows by SageEngines, speech rows here): tile 32 r8, name 13 semibold
/// (+ «Рекомендуем» badge), description 12 `tx2`, status 11.5 `tx3`, optional progress bar.
pub struct ModelRow {
    pub tile: Tile,
    pub name: String,
    pub badge: Option<String>,
    pub desc: Option<String>,
    pub status: Option<Status>,
    /// `(fraction 0…1, «41 %»)` while downloading.
    pub progress: Option<(f64, String)>,
    /// Control column (`.ctl`); `None` = nothing (e.g. unavailable on this Mac).
    pub trailing: Option<View>,
    /// Selected (`.m.on`: accent tile).
    pub on: bool,
    /// Unavailable (`.r.dim`: name + tile at 45 %).
    pub dim: bool,
}

fn tile_view(tile: &Tile, on: bool, size: f64, radius: f64, font_size: f64) -> View {
    let p = palette();
    let (bg, fg) = if on { (p.acs, p.ac) } else { (p.bg3, p.tx2) };
    let inner = match tile {
        Tile::Letters(s) => Text::new(s.as_str()).font(display_font(font_size)).foreground(fg).fixed_size().into_view(),
        Tile::Glyph(g) => glyph(*g, 16.0, 1.4, fg),
    };
    ZStack::new(views![RoundedRectangle::new(radius).fill(bg), inner]).frame(FrameSpec::fixed(size, size))
}

/// Accent «Выбрана» mark (`.sel-t`: 6-pt dot + 12 medium accent).
pub fn selected_mark(text: &str) -> View {
    let p = palette();
    HStack::new(views![
        Circle::new().fill(p.ac).frame(FrameSpec::fixed(6.0, 6.0)),
        Text::new(text).font(ui_font(12.0, FontWeight::Medium)).foreground(p.ac).fixed_size(),
    ])
    .spacing(7.0)
    .into_view()
}

/// `.bar` + `.pct`: 4-pt accent bar and «41 %».
pub fn progress_line(fraction: f64, pct: &str) -> View {
    let p = palette();
    HStack::new(views![
        linear_progress(fraction.clamp(0.0, 1.0), 4.0).max_width_infinity(),
        css_lh(
            Text::new(pct).font(ui_font(11.0, FontWeight::Regular).monospaced_digit()).foreground(p.tx3).fixed_size(),
            11.0,
            FontWeight::Regular,
            BODY_LH,
        ),
    ])
    .spacing(10.0)
    .into_view()
}

/// `.r.m`.
pub fn model_row(m: ModelRow) -> View {
    let p = palette();
    let dim = if m.dim { 0.45 } else { 1.0 };
    let name = HStack::new(views![
        css_lh(
            Text::new(m.name.as_str()).font(ui_font(13.0, FontWeight::Semibold)).foreground(p.tx).fixed_size().opacity(dim),
            13.0,
            FontWeight::Semibold,
            BODY_LH,
        ),
        m.badge.as_deref().map(sage_badge),
    ])
    .spacing(8.0);
    let text = VStack::new(views![
        name,
        m.desc.as_deref().map(|d| {
            css_lh(Text::new(d).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size_axes(false, true), 12.0, FontWeight::Regular, 1.4)
        }),
        m.status.as_ref().map(|s| {
            css_lh(
                Text::new(s.text.as_str())
                    .font(ui_font(11.5, FontWeight::Regular))
                    .foreground(if s.error { p.error } else { p.tx3 })
                    .fixed_size_axes(false, true),
                11.5,
                FontWeight::Regular,
                1.4,
            )
            .padding_edges(Edges::TOP, 1.0)
        }),
        m.progress.as_ref().map(|(f, pct)| progress_line(*f, pct).padding_edges(Edges::TOP, 5.0)),
    ])
    .alignment(HAlign::Leading)
    .spacing(2.0)
    .max_width_infinity_leading();
    // The tile sits on the first line (`align-self: flex-start; margin-top: 1px`); the control is
    // centred on the whole row.
    let left = text
        .padding_edges(Edges::LEADING, 32.0 + 14.0)
        .overlay_aligned(tile_view(&m.tile, m.on, 32.0, 8.0, 13.0).opacity(dim).padding_edges(Edges::TOP, 1.0), Alignment::TOP_LEADING)
        .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY).alignment(Alignment::LEADING));
    HStack::new(views![left, m.trailing.map(|t| t.fixed_size())])
        .alignment(VAlign::Center)
        .spacing(14.0)
        .padding_edges(Edges::VERTICAL, 13.0)
        .padding_edges(Edges::HORIZONTAL, CARD_PAD_X)
        .max_width_infinity_leading()
}

/// Square letter/glyph tile of other sizes (cloud blocks 28, engine tiles 30).
pub fn tile(t: Tile, on: bool, size: f64, radius: f64, font_size: f64) -> View {
    tile_view(&t, on, size, radius, font_size)
}

// ── buttons and small controls ─────────────────────────────────────────────────────────────────

/// `.btn` variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BtnKind {
    /// Bordered (`bd2`), `bg3` (dark) / `bg2` (light).
    Normal,
    /// Accent fill (`.btn.pri`).
    Primary,
    /// Text only, `tx2` (`.btn.ghost`).
    Ghost,
    /// Text only, error colour (`.btn.ghost.danger`).
    GhostDanger,
}

/// `.btn`: 28 pt high, padding 0 12, radius 8, 12.5 medium, optional 13-pt leading glyph.
pub fn btn(label: &str, kind: BtnKind, icon: Option<Glyph>, action: impl Fn() + 'static) -> View {
    let label = label.to_owned();
    let action: Rc<dyn Fn()> = Rc::new(action);
    stateful(move |scope| {
        let hovering = scope.state(|| false);
        let p = palette();
        let h = hovering.get();
        let (fg, bg, border, weight) = match kind {
            BtnKind::Normal => (p.tx, if p.is_dark { p.bg3 } else { p.bg2 }, p.bd2, FontWeight::Medium),
            BtnKind::Primary => (p.on_accent, p.ac.opacity(if h { 0.92 } else { 1.0 }), Color::CLEAR, FontWeight::Semibold),
            BtnKind::Ghost => (p.tx2, if h { p.bgh } else { Color::CLEAR }, Color::CLEAR, FontWeight::Medium),
            BtnKind::GhostDanger => (p.error, if h { p.bgh } else { Color::CLEAR }, Color::CLEAR, FontWeight::Medium),
        };
        let hover_fill = if kind == BtnKind::Normal && h { p.bgh } else { Color::CLEAR };
        let a = action.clone();
        let set = hovering.clone();
        Button::new(
            move || a(),
            HStack::new(views![
                icon.map(|g| glyph(g, 13.0, 1.4, fg)),
                Text::new(label.as_str()).font(ui_font(12.5, weight)).foreground(fg).fixed_size(),
            ])
            .spacing(6.0)
            .padding_edges(Edges::HORIZONTAL, 12.0)
            .height(28.0)
            .background(RoundedRectangle::new(8.0).fill(bg))
            .overlay(RoundedRectangle::new(8.0).fill(hover_fill).allows_hit_testing(false))
            .overlay(RoundedRectangle::new(8.0).stroke_border(border, 1.0).allows_hit_testing(false))
            .content_shape(RoundedRectangle::new(8.0)),
        )
        .button_style(ButtonStyle::Plain)
        .on_hover(move |v| set.set(v))
    })
}

/// `.ibtn`: 28 × 28 icon button (`tx3`, 14-pt glyph), with an AppKit tooltip.
pub fn icon_btn(g: Glyph, help: &str, action: impl Fn() + 'static) -> View {
    let p = palette();
    Button::new(
        action,
        glyph(g, 14.0, 1.4, p.tx3).frame(FrameSpec::fixed(28.0, 28.0)).content_shape(RoundedRectangle::new(6.0)),
    )
    .button_style(ButtonStyle::Plain)
    .hover_highlight(p.bgh, 6.0)
    .help(help)
}

/// `.pill`: 22 pt capsule, 11.5 medium; `ok` = accent soft with a dot («Ключ активен»,
/// «Синхронизировано», «Актуально»), else neutral («Нет ключа»).
pub fn pill(text: &str, ok: bool) -> View {
    let p = palette();
    let (bg, fg) = if ok { (p.acs, p.ac) } else { (p.bgh, p.tx2) };
    HStack::new(views![
        ok.then(|| Circle::new().fill(p.ac).frame(FrameSpec::fixed(6.0, 6.0))),
        Text::new(text).font(ui_font(11.5, FontWeight::Medium)).foreground(fg).fixed_size(),
    ])
    .spacing(6.0)
    .padding_edges(Edges::HORIZONTAL, 9.0)
    .height(22.0)
    .background(Capsule::new().fill(bg))
}

/// `.spin`: 14-pt spinner in the accent colour.
pub fn spinner(size: f64) -> View {
    sage_spinner(size, Some(palette().ac))
}

/// `.popup`: a select field (28 pt, `inp`, `bd` border, radius 8, value 12.5 + ⇕) that opens a
/// popover with the options (never an AppKit menu: no menu-tracking session).
pub fn select_field<T: Clone + PartialEq + 'static>(value: &str, options: Vec<(T, String)>, selected: Option<T>, on_pick: impl Fn(T) + 'static) -> View {
    let value = value.to_owned();
    let options = Rc::new(options);
    let on_pick: Rc<dyn Fn(T)> = Rc::new(on_pick);
    stateful(move |scope| {
        let open = scope.state(|| false);
        let p = palette();
        let label = HStack::new(views![
            Text::new(value.as_str()).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx).fixed_size(),
            glyph(Glyph::UpDown, 11.0, 1.4, p.tx3),
        ])
        .spacing(8.0)
        .padding_edges(Edges::LEADING, 11.0)
        .padding_edges(Edges::TRAILING, 9.0)
        .height(28.0)
        .background(RoundedRectangle::new(8.0).fill(p.inp))
        .overlay(RoundedRectangle::new(8.0).stroke_border(p.bd, 1.0).allows_hit_testing(false))
        .content_shape(RoundedRectangle::new(8.0));
        let toggle = open.clone();
        let (opts, pick, sel, close) = (options.clone(), on_pick.clone(), selected.clone(), open.clone());
        Button::new(move || toggle.set(!toggle.get()), label)
            .button_style(ButtonStyle::Plain)
            .popover(open.binding(), Edge::Bottom, move || select_list(&opts, sel.as_ref(), &pick, &close))
    })
}

fn select_list<T: Clone + PartialEq + 'static>(options: &[(T, String)], selected: Option<&T>, pick: &Rc<dyn Fn(T)>, open: &State<bool>) -> View {
    let p = palette();
    let rows: Vec<View> = options
        .iter()
        .map(|(v, label)| {
            let is_sel = selected == Some(v);
            let (pick, v, open) = (pick.clone(), v.clone(), open.clone());
            Button::new(
                move || {
                    open.set(false);
                    pick(v.clone());
                },
                HStack::new(views![
                    Text::new(label.as_str()).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx).fixed_size(),
                    Spacer::min_length(16.0),
                    is_sel.then(|| glyph(Glyph::Check, 12.0, 1.6, p.ac)),
                ])
                .padding_edges(Edges::HORIZONTAL, 10.0)
                .height(28.0)
                .content_shape(Rectangle::new()),
            )
            .button_style(ButtonStyle::Plain)
            .hover_highlight(p.bgh, 6.0)
        })
        .collect();
    VStack::new(rows).alignment(HAlign::Leading).spacing(0.0).padding(4.0).frame(FrameSpec::new().min_width(180.0)).background(p.bg2)
}

/// `.field`: 30-pt input (`inp`, `bd` border → error border, radius 8), plain or secure, with a
/// theme-coloured placeholder; `mono` = SF Mono 12 (keys, URLs).
pub fn field(text: Binding<String>, placeholder: &str, secure: bool, mono: bool, error: bool) -> View {
    let p = palette();
    let empty = text.get().is_empty();
    let input = if secure { SecureField::new("", text) } else { TextField::new("", text) };
    field_chrome(input.font(field_font(mono)).foreground(p.tx), placeholder, empty, mono, error)
}

/// An empty [`field`] without its native text field (same frame, chrome and placeholder): drawn for
/// the one frame before a tab mounts its fields (see `git::go_live`).
pub fn field_stand_in(placeholder: &str, mono: bool) -> View {
    field_chrome(Color::CLEAR, placeholder, true, mono, false)
}

fn field_font(mono: bool) -> Font {
    if mono { Font::system_mono(12.0, FontWeight::Regular) } else { ui_font(12.5, FontWeight::Regular) }
}

pub(super) fn prepare_field_metrics() {
    for mono in [true, false] {
        kit_ui::appkit::text_field::field_line_height(&field_font(mono));
    }
}

fn field_chrome(input: impl IntoView, placeholder: &str, empty: bool, mono: bool, error: bool) -> View {
    let p = palette();
    sage_placeholder(input, placeholder, empty)
        .font(field_font(mono))
        .padding_edges(Edges::HORIZONTAL, 10.0)
        .height(30.0)
        .max_width_infinity()
        .background(RoundedRectangle::new(8.0).fill(p.inp))
        .overlay(RoundedRectangle::new(8.0).stroke_border(if error { p.error } else { p.bd }, 1.0).allows_hit_testing(false))
}

/// Extra layout helpers.
pub trait ChromeExt: IntoView + Sized {
    /// `.frame(maxWidth: .infinity, alignment: .leading)`.
    fn max_width_infinity_leading(self) -> View {
        self.frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    }
}

impl<T: IntoView> ChromeExt for T {}
