//! `Components/SageButton.swift` — `SageButton` (primary / secondary / ghost) and `AskSagePill`.

use std::rc::Rc;

use kit_ui::prelude::*;

use crate::icons::spark_mark;
use crate::tokens::{Radius, Spacing, ThemePalette, palette};
use crate::typography::{SageTextStyle, SageTypeExt};

/// `SageButtonKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SageButtonKind {
    #[default]
    Primary,
    Secondary,
    Ghost,
}

/// `SageButton(title, kind:, icon:, fullWidth:, action:)` — padding 9×16, radius 9, `uiMedium`.
pub struct SageButton {
    title: String,
    kind: SageButtonKind,
    icon: Option<String>,
    full_width: bool,
    hover: Option<bool>,
    action: Rc<dyn Fn()>,
}

impl SageButton {
    pub fn new(title: impl Into<String>, action: impl Fn() + 'static) -> SageButton {
        SageButton { title: title.into(), kind: SageButtonKind::Primary, icon: None, full_width: false, hover: None, action: Rc::new(action) }
    }
    pub fn kind(mut self, kind: SageButtonKind) -> Self {
        self.kind = kind;
        self
    }
    /// SF Symbol name before the title.
    pub fn icon(mut self, symbol: impl Into<String>) -> Self {
        self.icon = Some(symbol.into());
        self
    }
    pub fn full_width(mut self, on: bool) -> Self {
        self.full_width = on;
        self
    }
    /// Pins the hover state (previews / visual diff); `None` = live.
    pub fn forced_hover(mut self, hover: Option<bool>) -> Self {
        self.hover = hover;
        self
    }
}

/// `SageButton.body` label at a fixed hover state.
pub fn sage_button_label(p: &ThemePalette, title: &str, kind: SageButtonKind, icon: Option<&str>, full_width: bool, hovering: bool) -> View {
    let (fg, bg, border) = match kind {
        SageButtonKind::Primary => (p.on_accent, p.ac.opacity(if hovering { 0.92 } else { 1.0 }), Color::CLEAR),
        SageButtonKind::Secondary => (p.tx, if hovering { p.bgh } else { Color::CLEAR }, p.bd),
        SageButtonKind::Ghost => (p.tx2, if hovering { p.bgh } else { Color::CLEAR }, Color::CLEAR),
    };
    let label = HStack::new(views![icon.map(Image::system), Text::new(title)])
        .spacing(Spacing::XS)
        .sage_type(SageTextStyle::UiMedium)
        .foreground(fg)
        .padding_edges(Edges::VERTICAL, 9.0)
        .padding_edges(Edges::HORIZONTAL, 16.0);
    let label = if full_width { label.max_width_infinity() } else { label };
    label
        .background(bg)
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(border, 1.0))
        .clip_shape(RoundedRectangle::new(Radius::MD))
}

impl IntoView for SageButton {
    fn into_view(self) -> View {
        let SageButton { title, kind, icon, full_width, hover, action } = self;
        stateful(move |scope| {
            let hovering = scope.state(|| false);
            let h = hover.unwrap_or_else(|| hovering.get());
            let set = hovering.clone();
            let action = action.clone();
            Button::new(move || action(), sage_button_label(&palette(), &title, kind, icon.as_deref(), full_width, h))
                .button_style(ButtonStyle::Plain)
                .on_hover(move |v| set.set(v))
        })
    }
}

/// `AskSagePill` border sweep period (`TimelineView` angle period 4.5 s).
pub const ASK_PILL_PERIOD: f64 = 4.5;

/// `AskSagePill` body at a fixed sweep `angle_deg` / hover state.
pub fn ask_sage_pill_body(p: &ThemePalette, title: &str, shortcut: Option<&str>, angle_deg: f64, hovering: bool) -> View {
    let shortcut = shortcut.map(|s| {
        Text::new(s)
            .font(Font::system_mono(10.0, FontWeight::Regular))
            .foreground(p.tx3)
            .padding_edges(Edges::HORIZONTAL, 4.0)
            .overlay(RoundedRectangle::new(3.0).stroke_border(p.bd, 1.0))
    });
    let sweep = AngularGradient::new(
        Gradient::colors(vec![p.bd2, p.ac.opacity(if hovering { 0.95 } else { 0.6 }), p.bd2, p.bd2]),
        UnitPoint::CENTER,
        Angle::degrees(angle_deg),
    );
    HStack::new(views![
        spark_mark(14.0, p.ac),
        Text::new(title).sage_type(SageTextStyle::UiMedium).foreground(p.tx).fixed_size_axes(true, false),
        shortcut,
    ])
    .spacing(7.0)
    .padding_edges(Edges::VERTICAL, 8.0)
    .padding_edges(Edges::HORIZONTAL, 14.0)
    .background(p.bg2)
    .overlay(RoundedRectangle::new(Radius::MD).stroke_border(sweep, 1.2))
    .clip_shape(RoundedRectangle::new(Radius::MD))
}

/// `AskSagePill(title, shortcut: "⌘J", action:)` — «Спросить Sage ✦ ⌘J» with a rotating conic
/// border. Swift redraws the angle in a 24 fps `TimelineView`; here the angle is one linear
/// repeat-forever CA animation (render server, smooth instead of 24 fps steps).
pub fn ask_sage_pill(title: impl Into<String>, shortcut: Option<&str>, action: impl Fn() + 'static) -> View {
    let title = title.into();
    let shortcut = shortcut.map(str::to_string);
    let action: Rc<dyn Fn()> = Rc::new(action);
    stateful(move |scope| {
        let angle = scope.state(|| 0.0_f64);
        let hovering = scope.state(|| false);
        let (a, hs, action) = (angle.clone(), hovering.clone(), action.clone());
        Button::new(move || action(), ask_sage_pill_body(&palette(), &title, shortcut.as_deref(), angle.get(), hovering.get()))
            .button_style(ButtonStyle::Plain)
            .on_hover(move |v| hs.set(v))
            .on_appear(move || {
                a.set(0.0);
                with_animation(Animation::linear(ASK_PILL_PERIOD).repeat_forever(false), || a.set(360.0));
            })
    })
}
