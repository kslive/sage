//! Оформление (`SettingsView.swift:341-387`): theme cards Тёмная/Светлая/Авто with mini previews and
//! the five accent swatches. Writes `sage.theme.mode` / `sage.theme.accent`; the shell watches both
//! keys and re-applies the palette (`AppModel::reload_theme`).

use kit_ui::prelude::*;
use sage_core::localization::Key;
use sage_core::settings::Settings;
use sage_design::prelude::*;

use super::Ctx;
use super::chrome::{BODY_LH, CardItem, ChromeExt, card, card_head, css_lh, pad, row, ui_font};

pub(crate) fn appearance_tab(cx: &Ctx) -> Vec<View> {
    let cards = HStack::new(vec![
        theme_card(AppTheme::Dark, cx.t(Key::ThemeDark)),
        theme_card(AppTheme::Light, cx.t(Key::ThemeLight)),
        theme_card(AppTheme::Auto, cx.t(Key::ThemeAuto)),
    ])
    .spacing(12.0);
    vec![
        card(vec![card_head(cx.t(Key::SettingsTheme), None), CardItem::row(pad(cards))]),
        card(vec![CardItem::row(row(cx.t(Key::SettingsAccent), Some(cx.t(Key::SettingsAccentSub)), swatches()))]),
    ]
}

/// `themeCard(mode, label)`: 64-pt preview (`#08090A`/`#FFFFFF`, 26-pt rail, three lines), footer
/// with the label and a radio; accent border when selected.
fn theme_card(mode: AppTheme, label: &str) -> View {
    let p = palette();
    let selected = Settings.theme_mode() == mode;
    let dark = mode == AppTheme::Dark || (mode == AppTheme::Auto && p.is_dark);
    let (bg, rail, line) = if dark {
        (hex("#08090A"), Color::WHITE.opacity(0.10), Color::WHITE.opacity(0.14))
    } else {
        (hex("#FFFFFF"), Color::BLACK.opacity(0.06), Color::BLACK.opacity(0.10))
    };
    let lines = VStack::new(
        [0.60, 0.85, 0.70]
            .iter()
            .map(|&w| {
                GeometryReader::new(move |g: &GeometryProxy| {
                    RoundedRectangle::new(2.0).fill(line).frame(FrameSpec::fixed(g.size().width * w, 4.0)).max_width_infinity_leading()
                })
                .height(4.0)
            })
            .collect(),
    )
    .spacing(5.0)
    .padding_edges(Edges::TOP, 4.0)
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING));
    let preview = HStack::new(views![RoundedRectangle::new(4.0).fill(rail).width(26.0), lines])
        .spacing(6.0)
        .padding(8.0)
        .height(64.0)
        .max_width_infinity()
        .background(bg);
    let footer = HStack::new(views![
        css_lh(Text::new(label).font(ui_font(12.5, FontWeight::Medium)).foreground(p.tx).fixed_size(), 12.5, FontWeight::Medium, BODY_LH),
        Spacer::min_length(8.0),
        radio(selected),
    ])
    .padding_edges(Edges::VERTICAL, 9.0)
    .padding_edges(Edges::HORIZONTAL, 11.0);
    VStack::new(views![preview, footer])
        .spacing(0.0)
        .background(p.bg1)
        .clip_shape(RoundedRectangle::new(Radius::LG))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(if selected { p.ac } else { p.bd }, 1.5).allows_hit_testing(false))
        .content_shape(RoundedRectangle::new(Radius::LG))
        .cursor(Cursor::PointingHand)
        .on_tap(move || {
            if Settings.theme_mode() != mode {
                Settings.set_theme_mode(mode);
                kit_ui::invalidate();
            }
        })
        .frame(FrameSpec::new().max_width(f64::INFINITY))
        .id(("settings.theme", mode.raw()))
}

/// `.radio` (15 pt, 1.5 border `bd2` → accent with an 8-pt dot).
pub(crate) fn radio(on: bool) -> View {
    let p = palette();
    ZStack::new(views![
        Circle::new().stroke_border(if on { p.ac } else { p.bd2 }, 1.5),
        on.then(|| Circle::new().fill(p.ac).frame(FrameSpec::fixed(8.0, 8.0))),
    ])
    .frame(FrameSpec::fixed(15.0, 15.0))
}

/// Five 24-pt accent circles, gap 9; the current one ringed (2 pt gap in `bg`, 2 pt `tx`).
fn swatches() -> View {
    let p = palette();
    let current = Settings.theme_accent();
    let items: Vec<View> = AccentPreset::ALL
        .iter()
        .map(|preset| {
            let on = preset.id == current.id;
            let preset = *preset;
            let fill = hex(if p.is_dark { preset.dark_hex } else { preset.light_hex });
            ZStack::new(views![
                on.then(|| Circle::new().stroke_border(p.tx, 2.0).frame(FrameSpec::fixed(32.0, 32.0))),
                Circle::new().fill(fill).frame(FrameSpec::fixed(24.0, 24.0)),
            ])
            .frame(FrameSpec::fixed(24.0, 24.0))
            .content_shape(Circle::new())
            .cursor(Cursor::PointingHand)
            .on_tap(move || {
                if Settings.theme_accent().id != preset.id {
                    Settings.set_theme_accent(&preset);
                    kit_ui::invalidate();
                }
            })
            .id(("settings.accent", preset.id))
        })
        .collect();
    HStack::new(items).spacing(9.0).into_view()
}
