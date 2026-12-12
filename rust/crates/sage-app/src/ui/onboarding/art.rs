//! Shared pieces of the first-run screens (onboarding B «Живое превью», What's New B «Чат на сцене»):
//! the mockup's line icons (exact SVG paths of `docs/rust-port/mockups/first-run/assets/proto.js`),
//! the step-content widgets (option row, radio, note, chip, buttons) and the honest size/speed/ETA
//! formatting in the UI language. Sizes/colours follow `mockups/first-run/assets/{sage,onboarding}.css`.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{AppLanguage, Key, tr};
use sage_design::prelude::*;

/// Mockup line icon (`proto.js` `I`): view box, path, stroke width (`None` = filled).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Spark,
    SparkB,
    Folder,
    FolderOpen,
    Doc,
    Check,
    ChevDown,
    Lock,
    Mac,
    Cloud,
    Mic,
    MicOff,
    Globe,
    Arrow,
    Bolt,
    Key,
    Wave,
    Undo,
    Search,
    Close,
    Gear,
    Edit,
}

impl Icon {
    fn spec(self) -> (f64, &'static str, Option<f64>) {
        match self {
            Icon::Spark => (24.0, SageIcons::SPARK_LOGO, None),
            Icon::SparkB => (24.0, SageIcons::SPARK, None),
            Icon::Folder => (
                20.0,
                "M2.5 6a1.5 1.5 0 0 1 1.5 -1.5h2.6c.43 0 .84 .18 1.13 .5l.74 .8a1.5 1.5 0 0 0 1.1 .48H16A1.5 1.5 0 0 1 17.5 7.8V14A1.5 1.5 0 0 1 16 15.5H4A1.5 1.5 0 0 1 2.5 14V6z",
                Some(1.4),
            ),
            Icon::FolderOpen => (
                20.0,
                "M2.5 6.2 3.6 5h3c.43 0 .84 .18 1.13 .5l.74 .8a1.5 1.5 0 0 0 1.1 .48H16A1.5 1.5 0 0 1 17.5 8.3l-.7 5.9A1.5 1.5 0 0 1 15.3 15.5H4.2a1.5 1.5 0 0 1 -1.49 -1.32L2.5 6.2z",
                Some(1.4),
            ),
            Icon::Doc => (
                20.0,
                "M5 2.75h5.1L15.25 7.9V16A1.25 1.25 0 0 1 14 17.25H5A1.25 1.25 0 0 1 3.75 16V4A1.25 1.25 0 0 1 5 2.75z M9.9 3v4.4h4.4",
                Some(1.35),
            ),
            Icon::Check => (16.0, "M3 8.5l3.2 3L13 4.5", Some(1.8)),
            Icon::ChevDown => (16.0, "M4 6l4 4 4-4", Some(1.6)),
            Icon::Lock => (16.0, "M5 7V5.2a3 3 0 0 1 6 0V7 M3.8 7h8.4v6.5H3.8z", Some(1.4)),
            Icon::Mac => (20.0, "M3.5 4.5a1 1 0 0 1 1-1h11a1 1 0 0 1 1 1v8h-13z M1.5 15h17 M8 12.5h4", Some(1.4)),
            Icon::Cloud => (20.0, "M6.2 15.5h8.3a3.4 3.4 0 0 0 .5-6.8A5 5 0 0 0 5.4 9.6a3 3 0 0 0 .8 5.9z", Some(1.4)),
            Icon::Mic => (
                20.0,
                "M10 2.5a2.5 2.5 0 0 1 2.5 2.5v4.5a2.5 2.5 0 0 1-5 0V5A2.5 2.5 0 0 1 10 2.5z M5 9.5a5 5 0 0 0 10 0 M10 14.5v3",
                Some(1.4),
            ),
            Icon::MicOff => (
                20.0,
                "M7.5 5V9.5a2.5 2.5 0 0 0 4.2 1.8 M12.5 8V5a2.5 2.5 0 0 0-4.6-1.3 M5 9.5a5 5 0 0 0 8.3 3.7 M15 9.5c0 .6-.1 1.2-.3 1.7 M10 14.5v3 M3 3l14 14",
                Some(1.4),
            ),
            Icon::Globe => (
                20.0,
                "M10 2.5a7.5 7.5 0 1 0 0 15a7.5 7.5 0 1 0 0-15z M2.5 10h15 M10 2.5c2 2 3 4.6 3 7.5s-1 5.5-3 7.5c-2-2-3-4.6-3-7.5s1-5.5 3-7.5z",
                Some(1.3),
            ),
            Icon::Arrow => (20.0, "M4 10h12 M11 5l5 5-5 5", Some(1.6)),
            Icon::Bolt => (20.0, "M11.2 2.5 4.5 11h5l-.7 6.5L15.5 9h-5z", Some(1.4)),
            Icon::Key => (20.0, "M7 9.5a3.5 3.5 0 1 0 0 .01z M10.2 10.8 17 10.8 M14.5 10.8v2.4 M16.8 10.8v1.8", Some(1.4)),
            Icon::Wave => (20.0, "M3 9v2 M6 6.5v7 M9 4v12 M12 7v6 M15 5.5v9 M18 9v2", Some(1.5)),
            Icon::Undo => (20.0, "M7 4.5 3.5 8 7 11.5 M3.5 8H12a4.5 4.5 0 0 1 0 9h-2.5", Some(1.5)),
            Icon::Search => (20.0, "M8.5 3a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z M12.5 12.5l4.5 4.5", Some(1.5)),
            Icon::Close => (16.0, "M4 4l8 8 M12 4l-8 8", Some(1.6)),
            Icon::Gear => (16.0, SageIcons::GEAR_COG, Some(1.1)),
            Icon::Edit => (20.0, "M12.5 4.5l3 3L7.5 15.5H4.5v-3z M10.5 6.5l3 3", Some(1.4)),
        }
    }
}

/// The icon at `size` pt in `color` (round caps/joins like the mockup's SVG).
pub fn icon(i: Icon, size: f64, color: Color) -> View {
    let (vb, d, w) = i.spec();
    let shape = svg_shape(d, Size::new(vb, vb));
    match w {
        None => shape.fill(color),
        Some(w) => shape.stroke(
            color,
            StrokeStyle { line_width: w * size / vb, line_cap: LineCap::Round, line_join: LineJoin::Round, ..StrokeStyle::width(1.0) },
        ),
    }
    .frame(FrameSpec::fixed(size, size))
}

// ── colours ─────────────────────────────────────────────────────────────────────────────────────

/// `--err-bg` / `--err-bd` of the mockup (EB5757 at 10 % / 8 % and 30 %).
pub fn err_fill(p: &ThemePalette) -> Color {
    hex("#EB5757").opacity(if p.is_dark { 0.10 } else { 0.08 })
}
pub fn err_border() -> Color {
    hex("#EB5757").opacity(0.30)
}

// ── formatting (mockup `size()`/`num()`: decimal units, ru decimal comma) ──────────────────────

/// «3,06 ГБ» / «37 MB»: ≥ 1 GB with two decimals, else whole MB (10^6-based like the catalog sizes).
pub fn size_text(bytes: u64, lang: AppLanguage) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000.0 {
        format!("{} {}", decimal(mb / 1000.0, 2, lang), tr(lang, Key::ObUnitGb))
    } else {
        format!("{} {}", mb.round() as u64, tr(lang, Key::ObUnitMb))
    }
}

/// Number with `digits` decimals and the language's decimal separator.
pub fn decimal(v: f64, digits: usize, lang: AppLanguage) -> String {
    let s = format!("{v:.digits$}");
    if lang == AppLanguage::Ru { s.replace('.', ",") } else { s }
}

/// The «a of b» pair of one download: «1,42 из 3,06 ГБ» (numerator without unit when both are GB, as
/// the mockup), else «12 из 37 МБ».
pub fn of_text(done: u64, total: u64, lang: AppLanguage) -> String {
    let a = if total as f64 >= 1e9 { decimal(done as f64 / 1e9, 2, lang) } else { format!("{}", (done as f64 / 1e6).round() as u64) };
    sage_core::localization::fill(tr(lang, Key::ObDlOf), &[("a", &a), ("b", &size_text(total, lang))])
}

/// «41 МБ/с» (decimal MB/s; one decimal below 10).
pub fn speed_text(bytes_per_sec: f64, lang: AppLanguage) -> String {
    let mbps = bytes_per_sec / 1e6;
    let v = if mbps >= 10.0 { format!("{}", mbps.round() as u64) } else { decimal(mbps, 1, lang) };
    format!("{v} {}", tr(lang, Key::ObSpeedUnit))
}

/// «41 с» / «3 мин» (mockup `fmtEta`).
pub fn eta_text(secs: u64, lang: AppLanguage) -> String {
    if secs >= 60 {
        format!("{} {}", (secs as f64 / 60.0).round() as u64, tr(lang, Key::ObUnitMin))
    } else {
        format!("{} {}", secs.max(1), tr(lang, Key::ObUnitSec))
    }
}

/// «A, B and C» in `lang` (last separator localized).
pub fn join_list(items: &[String], lang: AppLanguage) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} {} {}", items[..n - 1].join(", "), tr(lang, Key::ObListAnd), items[n - 1]),
    }
}

/// Escapes inline-markdown control characters of a file/folder name.
pub fn md_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

// ── widgets ─────────────────────────────────────────────────────────────────────────────────────

/// `.radio` (18 pt, 1.5 pt ring; on = accent ring + 9 pt dot).
pub fn radio(p: &ThemePalette, on: bool) -> View {
    ZStack::new(views![
        Circle::new().stroke_border(if on { p.ac } else { p.bd2 }, 1.5),
        on.then(|| Circle::new().fill(p.ac).frame(FrameSpec::fixed(9.0, 9.0))),
    ])
    .frame(FrameSpec::fixed(18.0, 18.0))
}

/// `.opt`: a selectable row (radius 11, bg1 + hairline; selected = accent soft + accent border;
/// `dim` = 45 % and not clickable). `compact` = 9×14 padding.
pub fn option_row(p: &ThemePalette, selected: bool, dim: bool, compact: bool, content: View, action: Option<Rc<dyn Fn()>>) -> View {
    let (v, h) = if compact { (9.0, 14.0) } else { (13.0, 15.0) };
    let body = content
        .padding_edges(Edges::VERTICAL, v)
        .padding_edges(Edges::HORIZONTAL, h)
        .max_width_infinity()
        .background(RoundedRectangle::new(Radius::LG).fill(if selected { p.acs } else { p.bg1 }))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(if selected { p.ac } else { p.bd }, 1.0))
        .animation(SageMotion::quick(), selected);
    let body = if dim { body.opacity(0.45) } else { body };
    match action.filter(|_| !dim) {
        Some(a) => Button::new(move || a(), body).button_style(ButtonStyle::Plain).into_view(),
        None => body,
    }
}

/// `.note`: icon + text box (bg1, hairline, radius 9); `error` = the red variant.
pub fn note(p: &ThemePalette, i: Option<Icon>, text: &str, error: bool, centered: bool) -> View {
    let (fill, border, fg) = if error { (err_fill(p), err_border(), p.error) } else { (p.bg1, p.bd, p.tx2) };
    let text = Text::new(text)
        .font(sage_font(12.5, FontWeight::Regular))
        .foreground(fg)
        .line_spacing(3.0)
        .multiline_text_alignment(if centered { TextAlignment::Center } else { TextAlignment::Leading })
        .fixed_size_axes(false, true);
    HStack::new(views![i.map(|i| icon(i, 15.0, p.ac).padding_edges(Edges::TOP, 1.0)), text, (!centered).then(|| Spacer::min_length(0.0))])
        .alignment(VAlign::Top)
        .spacing(9.0)
        .padding_edges(Edges::VERTICAL, 12.0)
        .padding_edges(Edges::HORIZONTAL, 14.0)
        .max_width_infinity()
        .background(RoundedRectangle::new(Radius::MD).fill(fill))
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(border, 1.0))
}

/// `.chip` (ready step): accent icon + text, bg1 + hairline, radius 9.
pub fn chip(p: &ThemePalette, i: Icon, text: &str) -> View {
    HStack::new(views![icon(i, 13.0, p.ac), Text::new(text).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1))])
        .spacing(6.0)
        .padding_edges(Edges::VERTICAL, 7.0)
        .padding_edges(Edges::HORIZONTAL, 13.0)
        .background(RoundedRectangle::new(Radius::MD).fill(p.bg1))
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0))
        .fixed_size()
}

/// `.badge` (accent) / `.badge.muted`.
pub fn badge(p: &ThemePalette, text: &str, muted: bool) -> View {
    if !muted {
        return sage_badge(text);
    }
    Text::new(text)
        .font(Font::system(10.5, FontWeight::Semibold))
        .foreground(p.tx2)
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .background(Capsule::new().fill(p.bg3))
        .fixed_size()
}

/// Button size of the nav row / CTAs: `.btn` (9×16, radius 9, 13.5) or `.btn.lg` (12×18, radius 11, 14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnSize {
    Regular,
    Large,
}

/// `.btn.primary` / `.btn.secondary` with an optional trailing arrow; `enabled = false` = 50 % and
/// inert. `scale` multiplies every metric (What's New ×k).
#[allow(clippy::too_many_arguments)]
pub fn button(
    p: &ThemePalette,
    title: &str,
    primary: bool,
    arrow: bool,
    size: BtnSize,
    min_width: Option<f64>,
    enabled: bool,
    scale: f64,
    action: Rc<dyn Fn()>,
) -> View {
    let s = |v: f64| (v * scale).round();
    let (pv, ph, r, fs) = match size {
        BtnSize::Regular => (9.0, 16.0, Radius::MD, 13.5),
        BtnSize::Large => (12.0, 18.0, Radius::LG, 14.0),
    };
    let fg = if primary { p.on_accent } else { p.tx };
    let label = HStack::new(views![
        Text::new(title).font(sage_font(fs * scale, FontWeight::Medium)).foreground(fg).line_limit(Some(1)),
        arrow.then(|| icon(Icon::Arrow, s(14.0), fg)),
    ])
    .spacing(s(8.0))
    .padding_edges(Edges::VERTICAL, s(pv))
    .padding_edges(Edges::HORIZONTAL, s(ph))
    .frame(FrameSpec::new().min_width(min_width.unwrap_or(0.0) * scale))
    .background(RoundedRectangle::new(r * scale).fill(if primary { p.ac } else { Color::CLEAR }))
    .overlay(RoundedRectangle::new(r * scale).stroke_border(if primary { Color::CLEAR } else { p.bd }, 1.0))
    .fixed_size()
    .opacity(if enabled { 1.0 } else { 0.5 });
    Button::new(move || action(), label).button_style(ButtonStyle::Plain).disabled(!enabled).into_view()
}

/// `.itile`: rounded icon tile (`bg3`), accent icon when `on`.
pub fn tile(p: &ThemePalette, i: Icon, side: f64, radius: f64, icon_size: f64, on: bool) -> View {
    icon(i, icon_size, if on { p.ac } else { p.tx2 })
        .frame(FrameSpec::fixed(side, side))
        .background(RoundedRectangle::new(radius).fill(p.bg3))
}

/// Uppercased caption (`.cap`: 11 semibold, +0.44 tracking).
pub fn caption(text: &str, color: Color) -> View {
    Text::new(text.to_uppercase()).font(sage_font(11.0, FontWeight::Semibold)).tracking(0.44).foreground(color).into_view()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times_follow_the_mockup_formatting() {
        use AppLanguage::{En, Ru};
        assert_eq!(size_text(3_060_000_000, Ru), "3,06 ГБ");
        assert_eq!(size_text(3_060_000_000, En), "3.06 GB");
        assert_eq!(size_text(37_000_000, Ru), "37 МБ");
        assert_eq!(of_text(1_420_000_000, 3_060_000_000, Ru), "1,42 из 3,06 ГБ");
        assert_eq!(of_text(12_400_000, 37_000_000, En), "12 of 37 MB");
        assert_eq!(speed_text(41_200_000.0, Ru), "41 МБ/с");
        assert_eq!(speed_text(4_250_000.0, En), "4.2 MB/s");
        assert_eq!(eta_text(41, Ru), "41 с");
        assert_eq!(eta_text(150, En), "3 min");
        assert_eq!(join_list(&["A".into(), "B".into(), "C".into()], Ru), "A, B и C");
        assert_eq!(join_list(&["A".into()], En), "A");
        assert_eq!(md_escape("a*b_c"), "a\\*b\\_c");
    }
}
