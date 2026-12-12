//! `Components/MarkdownBlocksView.swift` — `MarkdownBlock`s (sage-core) as native views (editor
//! preview, chat answers). Inline runs are Markdown source rendered by `Text::markdown_inline`.
//! This is the 1.1.0 base; the 2.0 transcript (W11) extends it (nested lists, code highlighting,
//! selection) in its own module.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::markdown::{BlockId, MarkdownBlock};

use crate::icons::spark_mark;
use crate::tokens::{Radius, ThemePalette, palette};
use crate::typography::{SageFontFamily, SageTextStyle, SageTypeExt};

fn inline(s: &str) -> Text {
    Text::markdown_inline(s)
}

/// `headingFont(level)`: 1 → Cabinet Grotesk Bold 30, 2 → 21, else General Sans Semibold 17.
pub fn heading_font(level: u8) -> Font {
    use SageFontFamily as F;
    match level {
        1 => F::font(F::DISPLAY, 30.0, FontWeight::Bold),
        2 => F::font(F::DISPLAY, 21.0, FontWeight::Bold),
        _ => F::font(F::TEXT_SEMIBOLD, 17.0, FontWeight::Semibold),
    }
}

fn checkbox(p: &ThemePalette, checked: bool, line: usize, on_toggle: Option<Rc<dyn Fn(usize)>>) -> View {
    let enabled = on_toggle.is_some();
    let face = ZStack::new(views![
        RoundedRectangle::new(5.0).fill(if checked { p.ac } else { Color::CLEAR }),
        RoundedRectangle::new(5.0).stroke_border(if checked { Color::CLEAR } else { p.bd2 }, 1.6),
        checked.then(|| Image::system("checkmark").font(Font::system(10.0, FontWeight::Bold)).foreground(p.on_accent)),
    ])
    .frame(FrameSpec::fixed(18.0, 18.0));
    Button::new(
        move || {
            if let Some(f) = &on_toggle {
                f(line)
            }
        },
        face,
    )
    .button_style(ButtonStyle::Plain)
    .disabled(!enabled)
}

fn table(p: &ThemePalette, headers: &[String], rows: &[Vec<String>]) -> View {
    let cell = |s: &str, header: bool| {
        let t = inline(s);
        let t = if header {
            t.sage_type(SageTextStyle::UiMedium).foreground(p.tx)
        } else {
            t.sage_type(SageTextStyle::Ui).foreground(p.tx2)
        };
        t.frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)).padding(8.0)
    };
    let mut children = vec![HStack::new(headers.iter().map(|h| cell(h, true)).collect()).spacing(0.0).background(p.bg2)];
    for row in rows {
        children.push(Divider::new().overlay(p.bd));
        children.push(HStack::new(row.iter().map(|c| cell(c, false)).collect()).spacing(0.0).into_view());
    }
    VStack::new(children)
        .spacing(0.0)
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0))
        .clip_shape(RoundedRectangle::new(Radius::MD))
}

/// One block row (`row(for:isFirst:)`).
pub fn markdown_block(p: &ThemePalette, block: &MarkdownBlock, is_first: bool, on_toggle: Option<Rc<dyn Fn(usize)>>) -> View {
    match block {
        MarkdownBlock::Heading { level, text } => inline(text)
            .font(heading_font(*level))
            .tracking(if *level <= 2 { -0.4 } else { 0.0 })
            .foreground(p.tx)
            .padding_edges(Edges::TOP, if is_first { 0.0 } else if *level <= 2 { 14.0 } else { 8.0 }),
        MarkdownBlock::Paragraph(text) => inline(text).sage_type(SageTextStyle::Ui).foreground(p.tx).line_spacing(4.0),
        MarkdownBlock::CheckItem { checked, text, source_line } => {
            let t = if *checked { inline(text).strikethrough() } else { inline(text) };
            HStack::new(views![
                checkbox(p, *checked, *source_line, on_toggle),
                t.sage_type(SageTextStyle::Ui)
                    .foreground(if *checked { p.tx3 } else { p.tx })
                    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
            ])
            .alignment(VAlign::Center)
            .spacing(10.0)
            .into_view()
        }
        MarkdownBlock::Bullet { text, depth } => HStack::new(views![
            Circle::new().fill(p.tx3).frame(FrameSpec::fixed(4.0, 4.0)).padding_edges(Edges::TOP, 7.0),
            inline(text).sage_type(SageTextStyle::Ui).foreground(p.tx),
        ])
        .alignment(VAlign::FirstTextBaseline)
        .spacing(9.0)
        .padding_edges(Edges::LEADING, *depth as f64 * 18.0),
        MarkdownBlock::Numbered { index, text } => HStack::new(views![
            Text::verbatim(format!("{index}."))
                .font(SageTextStyle::Ui.font().monospaced_digit())
                .tracking(SageTextStyle::Ui.tracking())
                .foreground(p.tx3),
            inline(text).sage_type(SageTextStyle::Ui).foreground(p.tx),
        ])
        .alignment(VAlign::FirstTextBaseline)
        .spacing(9.0)
        .into_view(),
        MarkdownBlock::Quote(text) => HStack::new(views![
            Rectangle::new().fill(p.bd2).width(3.0),
            inline(text).sage_type(SageTextStyle::Ui).foreground(p.tx2).italic().padding_edges(Edges::LEADING, 12.0),
        ])
        .spacing(0.0)
        .into_view(),
        MarkdownBlock::Callout { text, .. } => HStack::new(views![
            spark_mark(16.0, p.ac),
            inline(text).sage_type(SageTextStyle::Ui).foreground(p.tx),
        ])
        .alignment(VAlign::Top)
        .spacing(11.0)
        .padding(13.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .background(RoundedRectangle::new(Radius::LG).fill(p.acs))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(p.bd, 1.0)),
        MarkdownBlock::Code { language, code } => {
            let wide = || FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING);
            VStack::new(views![
                language.as_deref().map(|l| {
                    Text::verbatim(l)
                        .font(Font::system(10.5, FontWeight::Regular))
                        .foreground(p.tx3)
                        .padding_edges(Edges::HORIZONTAL, 11.0)
                        .padding_edges(Edges::VERTICAL, 5.0)
                        .frame(wide())
                        .background(p.bg2)
                }),
                Text::verbatim(code.as_str())
                    .font(Font::system_mono(12.5, FontWeight::Regular))
                    .foreground(p.tx)
                    .padding(11.0)
                    .frame(wide())
                    .background(p.bg1),
            ])
            .alignment(HAlign::Leading)
            .spacing(0.0)
            .clip_shape(RoundedRectangle::new(Radius::MD))
            .overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0))
        }
        MarkdownBlock::Table { headers, rows } => table(p, headers, rows),
        MarkdownBlock::Divider => Rectangle::new().fill(p.bd).height(1.0).padding_edges(Edges::VERTICAL, 6.0),
    }
}

/// `MarkdownBlocksView(blocks, onToggleCheck:)` — blocks from `sage_core::markdown::render_with_ids`
/// in a leading `VStack(spacing: 12)` keyed by the stable block ids; `on_toggle_check` receives the
/// checklist item's source line (checkboxes are disabled without it).
pub fn markdown_blocks_view(blocks: &[(BlockId, MarkdownBlock)], on_toggle_check: Option<Rc<dyn Fn(usize)>>) -> View {
    let p = palette();
    VStack::new(
        blocks
            .iter()
            .enumerate()
            .map(|(i, (id, b))| markdown_block(&p, b, i == 0, on_toggle_check.clone()).id(&id.0))
            .collect(),
    )
    .alignment(HAlign::Leading)
    .spacing(12.0)
    .into_view()
}
