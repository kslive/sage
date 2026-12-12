//! sage-design component cases. Paired 1:1 with `rust/tools/swiftui-ref-sage/Sources/CasesDesign.swift`:
//! same base names, sizes and bodies; each base renders for dark/light × the 5 accents
//! (`<base>__<d|l>_<accent>`), with the palette installed exactly like the Swift wrapper's
//! `.environment(\.palette, …)`.

use std::rc::Rc;

use kit_ui::prelude::*;
use kit_visual_diff::Case;
use sage_core::markdown::{BlockId, MarkdownBlock};
use sage_design::prelude::*;

fn noop() {}

type Body = fn(&ThemePalette) -> View;

/// `(base, width, height, body)` in CasesDesign.swift order.
const COMPONENTS: &[(&str, f64, f64, Body)] = &[
    ("ds_palette", 336.0, 120.0, palette_case),
    ("ds_type", 460.0, 330.0, type_case),
    ("ds_font_sage", 360.0, 140.0, font_sage_case),
    ("ds_icons_brand", 420.0, 100.0, icons_brand_case),
    ("ds_glyphs", 400.0, 104.0, glyphs_case),
    ("ds_button", 440.0, 200.0, button_case),
    ("ds_ask_pill", 380.0, 110.0, ask_pill_case),
    ("ds_toggle", 120.0, 40.0, toggle_case),
    ("ds_segmented", 300.0, 120.0, segmented_case),
    ("ds_badge_dot", 240.0, 40.0, badge_dot_case),
    ("ds_circular", 520.0, 150.0, circular_case),
    ("ds_linear", 300.0, 64.0, linear_case),
    ("ds_skeleton", 320.0, 84.0, skeleton_case),
    ("ds_spinner", 140.0, 44.0, spinner_case),
    ("ds_glow_ring", 200.0, 64.0, glow_ring_case),
    ("ds_typing_dots", 260.0, 32.0, typing_dots_case),
    ("ds_ai_glow", 600.0, 120.0, ai_glow_case),
    ("ds_onboarding_bg", 520.0, 340.0, onboarding_bg_case),
    ("ds_onboarding_bg_end", 520.0, 340.0, onboarding_bg_end_case),
    ("ds_toast", 460.0, 300.0, toast_case),
    ("ds_markdown", 480.0, 760.0, markdown_case),
    ("ds_placeholder_hover", 280.0, 70.0, placeholder_hover_case),
    ("ds_elevation", 340.0, 150.0, elevation_case),
];

/// Every component × dark/light × 5 accents.
pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for &(base, w, h, body) in COMPONENTS {
        for dark in [true, false] {
            for accent in AccentPreset::ALL {
                let p = if dark { ThemePalette::dark(accent) } else { ThemePalette::light(accent) };
                let name = format!("{base}__{}_{}", if dark { "d" } else { "l" }, accent.id);
                // Mirrors the reference wrapper (`Render.swift`): `.tint(palette.ac)` → link colour.
                let build = move || {
                    set_palette(p);
                    body(&p).link_color(p.ac)
                };
                out.push(Case::new(name, w, h, build).scheme(p.scheme()));
            }
        }
    }
    out
}

fn swatch(c: Color) -> View {
    Rectangle::new().fill(c).frame(FrameSpec::fixed(32.0, 32.0))
}

fn palette_case(p: &ThemePalette) -> View {
    VStack::new(views![
        HStack::new([p.bg, p.bg1, p.bg2, p.bg3, p.bgh, p.inp, p.bd, p.bd2].into_iter().map(swatch).collect()).spacing(6.0),
        HStack::new([p.tx, p.tx2, p.tx3, p.ac, p.acs, p.error, p.ob_top, p.on_accent].into_iter().map(swatch).collect()).spacing(6.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(6.0)
    .padding(12.0)
}

fn type_case(p: &ThemePalette) -> View {
    use SageTextStyle as S;
    VStack::new(views![
        Text::new("Sage 2.0").sage_type(S::DisplayXl),
        Text::new("Заметки и чат").sage_type(S::H1),
        Text::new("Настройки").sage_type(S::H2),
        Text::new("Модели на Mac").sage_type(S::H3),
        Text::new("Спросите Sage о своих заметках").sage_type(S::Body),
        Text::new("Whole vault · 1494 notes").sage_type(S::Ui),
        Text::new("Открыть папку").sage_type(S::UiMedium),
        Text::new("RECENT · НЕДАВНИЕ").sage_type(S::Caption),
        Text::new("12:34 · 4.4 GB").sage_type(S::Mono),
    ])
    .alignment(HAlign::Leading)
    .spacing(6.0)
    .foreground(p.tx)
    .padding(16.0)
}

fn font_sage_case(p: &ThemePalette) -> View {
    VStack::new(views![
        Text::new("Regular · Обычный").font(sage_font(13.0, FontWeight::Regular)),
        Text::new("Medium · Средний").font(sage_font(13.0, FontWeight::Medium)),
        Text::new("Semibold · Полужирный").font(sage_font(13.0, FontWeight::Semibold)),
        Text::new("Bold · Жирный").font(sage_font(13.0, FontWeight::Bold)),
        Text::new("Heavy → Bold").font(sage_font(13.0, FontWeight::Heavy)),
    ])
    .alignment(HAlign::Leading)
    .spacing(4.0)
    .foreground(p.tx)
    .padding(12.0)
}

fn icons_brand_case(p: &ThemePalette) -> View {
    HStack::new(views![
        spark_logo(24.0, p.ac),
        spark_logo(40.0, brand_green()),
        spark_mark(16.0, p.ac),
        spark_mark(24.0, p.tx),
        gear_icon(15.0, p.tx2),
        gear_icon(24.0, p.tx),
        github_mark(20.0, p.tx),
        app_mark(74.0),
    ])
    .spacing(14.0)
    .padding(13.0)
}

fn glyphs_case(p: &ThemePalette) -> View {
    let row = |size: f64, c: Color| HStack::new(SageGlyph::ALL.iter().map(|g| glyph_icon(*g, size, c)).collect()).spacing(8.0);
    VStack::new(views![row(12.0, p.tx2), row(16.0, p.tx), row(20.0, p.ac)]).alignment(HAlign::Leading).spacing(8.0).padding(12.0)
}

fn button_case(_: &ThemePalette) -> View {
    use SageButtonKind as K;
    VStack::new(views![
        HStack::new(views![
            SageButton::new("Продолжить", noop),
            SageButton::new("Назад", noop).kind(K::Secondary),
            SageButton::new("Пропустить", noop).kind(K::Ghost),
        ])
        .spacing(10.0),
        HStack::new(views![
            SageButton::new("Продолжить", noop).forced_hover(Some(true)),
            SageButton::new("Назад", noop).kind(K::Secondary).forced_hover(Some(true)),
            SageButton::new("Пропустить", noop).kind(K::Ghost).forced_hover(Some(true)),
        ])
        .spacing(10.0),
        SageButton::new("Скачать", noop).icon("arrow.down.circle"),
        SageButton::new("Во всю ширину", noop).kind(K::Secondary).full_width(true).into_view().width(300.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(12.0)
    .padding(14.0)
}

fn ask_pill_case(p: &ThemePalette) -> View {
    VStack::new(views![
        HStack::new(views![
            ask_sage_pill_body(p, "Спросить Sage", Some("⌘J"), 0.0, false),
            ask_sage_pill_body(p, "Спросить Sage", Some("⌘J"), 135.0, false),
        ])
        .spacing(12.0),
        HStack::new(views![
            ask_sage_pill_body(p, "Ask Sage", Some("⌘J"), 270.0, true),
            ask_sage_pill_body(p, "Спросить", None, 45.0, false),
        ])
        .spacing(12.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(10.0)
    .padding(12.0)
}

fn toggle_case(_: &ThemePalette) -> View {
    HStack::new(views![sage_toggle(Binding::constant(false)), sage_toggle(Binding::constant(true))]).spacing(12.0).padding(9.0)
}

fn segmented_case(_: &ThemePalette) -> View {
    VStack::new(views![
        sage_segmented(vec![SegmentItem::new(0, "Превью"), SegmentItem::new(1, "Markdown")], Binding::constant(0), false),
        sage_segmented(
            vec![SegmentItem::new(0, "A").monospaced(true), SegmentItem::new(1, "B").monospaced(true)],
            Binding::constant(1),
            false,
        ),
        sage_segmented(
            vec![SegmentItem::new(0, "На Mac"), SegmentItem::new(1, "DeepSeek"), SegmentItem::new(2, "GLM")],
            Binding::constant(1),
            true,
        ),
    ])
    .alignment(HAlign::Leading)
    .spacing(12.0)
    .padding(12.0)
}

fn badge_dot_case(p: &ThemePalette) -> View {
    HStack::new(views![sage_badge("Рекомендуем"), status_dot(7.0, None), status_dot(9.0, Some(p.error))]).spacing(12.0).padding(10.0)
}

fn circular_case(_: &ThemePalette) -> View {
    HStack::new(views![
        circular_progress(0.0, 118.0, 6.0, false),
        circular_progress(0.42, 118.0, 6.0, false),
        circular_progress(1.0, 118.0, 6.0, false),
        circular_progress(0.3, 118.0, 6.0, true),
        circular_progress(0.66, 64.0, 4.0, false),
    ])
    .spacing(16.0)
    .padding(12.0)
}

fn linear_case(_: &ThemePalette) -> View {
    VStack::new(views![linear_progress(0.0, 5.0), linear_progress(0.42, 5.0), linear_progress(1.0, 4.0)])
        .spacing(10.0)
        .width(260.0)
        .padding(12.0)
}

fn skeleton_case(p: &ThemePalette) -> View {
    VStack::new(views![
        skeleton_bar(Some(220.0), 11.0, false),
        skeleton_bar(Some(140.0), 9.0, false),
        skeleton_bar_at(p, Some(260.0), 11.0, 0.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(8.0)
    .padding(12.0)
}

fn spinner_case(p: &ThemePalette) -> View {
    HStack::new(views![sage_spinner_body(16.0, p.ac, 0.0), sage_spinner_body(20.0, p.tx2, 90.0), sage_spinner_body(24.0, p.ac, 200.0)])
        .spacing(12.0)
        .padding(10.0)
}

fn glow_ring_case(p: &ThemePalette) -> View {
    HStack::new(views![
        glow_ring_body(p, 15.0, 9.0, None, false),
        glow_ring_body(p, 15.0, 9.0, None, true),
        glow_ring_body(p, 26.0, 14.0, Some(7.0), false),
    ])
    .spacing(18.0)
    .padding(16.0)
}

fn typing_dots_case(p: &ThemePalette) -> View {
    HStack::new(views![
        typing_dots_body(p.tx3, 0),
        typing_dots_body(p.tx3, 1),
        typing_dots_body(p.tx3, 2),
        typing_dots_body(p.ac, 1),
    ])
    .spacing(20.0)
    .padding(12.0)
}

fn ai_glow_case(p: &ThemePalette) -> View {
    let card = || RoundedRectangle::new(11.0).fill(p.bg2).frame(FrameSpec::fixed(160.0, 70.0));
    HStack::new(views![
        ai_glow_border(card(), false, 11.0),
        card().overlay(ai_glow_overlay(p, true, 11.0, 0.0)),
        card().overlay(ai_glow_overlay(p, true, 11.0, 120.0)),
    ])
    .spacing(30.0)
    .padding(25.0)
}

fn onboarding_bg_case(p: &ThemePalette) -> View {
    onboarding_background_body(p, false)
}

fn onboarding_bg_end_case(p: &ThemePalette) -> View {
    onboarding_background_body(p, true)
}

fn toast_case(_: &ThemePalette) -> View {
    let on_action: Rc<dyn Fn()> = Rc::new(noop);
    VStack::new(views![
        toast_view(&Toast::new(1, "✓", "Заметка создана", ToastKind::Success), None),
        toast_view(&Toast::new(2, "⚠️", "Не удалось сохранить", ToastKind::Error), None),
        toast_view(&Toast::new(3, "ℹ︎", "Синхронизация выключена", ToastKind::Info), None),
        toast_view(
            &Toast::new(4, "✦", "Sage ответил", ToastKind::Success).subtitle("в Daily/2026-06-21.md").action("Открыть"),
            Some(on_action),
        ),
    ])
    .alignment(HAlign::Trailing)
    .spacing(14.0)
    .padding(24.0)
}

/// The block list of the `ds_markdown` case (inline Markdown source, as sage-core renders it).
pub fn markdown_fixture() -> Vec<(BlockId, MarkdownBlock)> {
    use MarkdownBlock as B;
    let s = |t: &str| t.to_string();
    let blocks = vec![
        B::Heading { level: 1, text: s("Планёрка") },
        B::Paragraph(s("Обсудили **релиз 2.0**, `cargo test` и [заметку](Work/W/Meetings/2026-06-21.md).")),
        B::Heading { level: 2, text: s("Задачи") },
        B::CheckItem { checked: false, text: s("Проверить OTA"), source_line: 5 },
        B::CheckItem { checked: true, text: s("Собрать *dev*-сборку"), source_line: 6 },
        B::Bullet { text: s("Поиск по хранилищу"), depth: 0 },
        B::Bullet { text: s("Индекс в фоне"), depth: 1 },
        B::Numbered { index: 1, text: s("Онбординг") },
        B::Numbered { index: 12, text: s("What's New") },
        B::Quote(s("Скорость — прежде всего.")),
        B::Callout { kind: s("note"), text: s("Sage видит только эту папку.") },
        B::Code { language: Some(s("swift")), code: s("let x = 42\nprint(x)") },
        B::Table { headers: vec![s("Модель"), s("Размер")], rows: vec![vec![s("Qwen3.5 4B"), s("2.9 GB")], vec![s("GigaChat"), s("5.1 GB")]] },
        B::Divider,
        B::Heading { level: 3, text: s("Итоги") },
    ];
    blocks.into_iter().enumerate().map(|(i, b)| (BlockId(format!("{i}")), b)).collect()
}

fn markdown_case(_: &ThemePalette) -> View {
    let toggle: Rc<dyn Fn(usize)> = Rc::new(|_| {});
    markdown_blocks_view(&markdown_fixture(), Some(toggle)).width(440.0).padding(20.0)
}

fn placeholder_hover_case(p: &ThemePalette) -> View {
    VStack::new(views![
        sage_placeholder(Color::CLEAR.into_view().frame(FrameSpec::fixed(220.0, 18.0)), "Спросите о заметках…", true),
        hover_highlight_body(
            Text::new("Наведение").font(sage_font(13.0, FontWeight::Regular)).foreground(p.tx).padding(6.0),
            p.bgh,
            Radius::SM,
            true,
        ),
    ])
    .alignment(HAlign::Leading)
    .spacing(10.0)
    .padding(10.0)
}

fn elevation_case(p: &ThemePalette) -> View {
    let card = || RoundedRectangle::new(11.0).fill(p.bg2).frame(FrameSpec::fixed(110.0, 70.0));
    HStack::new(views![card().sage_elevation(p), card().sage_elevation_low()]).spacing(40.0).padding(30.0)
}
