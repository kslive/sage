//! Toasts: `AppShellFeature/Sources/ToastView.swift` (`ToastView`, `ToastHost`) + the `Toast` model
//! of `CoreKit/Domain/UIModels.swift`. The queue/timer (`ToastCenter`, 2.8 s, one at a time) and the
//! action routing live in the shell (W14); this module is the visual component.

use std::rc::Rc;

use kit_ui::prelude::*;

use crate::motion::SageMotion;
use crate::progress::{glow_ring, glow_ring_body};
use crate::tokens::{Radius, SageViewExt, ThemePalette, palette};
use crate::typography::{SageTextStyle, SageTypeExt, sage_font};

/// `ToastCenter` auto-dismiss delay.
pub const TOAST_DURATION: f64 = 2.8;
/// `ToastView` max width.
pub const TOAST_MAX_WIDTH: f64 = 360.0;

/// `ToastKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ToastKind {
    #[default]
    Success,
    Error,
    Info,
}

/// `Toast` — simple (emoji + text) or actionable card (GlowRing, title, mono subtitle, accent
/// button) when `action_label` is set.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Toast {
    /// Identity: a new id = a new toast (`.id(toast.id)` → replace animates out + in).
    pub id: u64,
    pub icon: String,
    pub text: String,
    /// Mono path line of the actionable card («в Daily/2026-06-21.md»).
    pub subtitle: Option<String>,
    pub kind: ToastKind,
    /// Label of the action button («Открыть»); routing is the shell's.
    pub action_label: Option<String>,
}

impl Toast {
    pub fn new(id: u64, icon: impl Into<String>, text: impl Into<String>, kind: ToastKind) -> Toast {
        Toast { id, icon: icon.into(), text: text.into(), subtitle: None, kind, action_label: None }
    }
    pub fn subtitle(mut self, s: impl Into<String>) -> Self {
        self.subtitle = Some(s.into());
        self
    }
    pub fn action(mut self, label: impl Into<String>) -> Self {
        self.action_label = Some(label.into());
        self
    }
}

fn icon_color(p: &ThemePalette, kind: ToastKind) -> Color {
    match kind {
        ToastKind::Success => p.ac,
        ToastKind::Error => p.error,
        ToastKind::Info => p.tx2,
    }
}

fn border_color(p: &ThemePalette, t: &Toast) -> Color {
    if t.action_label.is_some() && t.kind == ToastKind::Success {
        return p.ac.opacity(0.32);
    }
    match t.kind {
        ToastKind::Success | ToastKind::Info => p.bd,
        ToastKind::Error => p.error.opacity(0.4),
    }
}

/// `ToastView(toast, onAction:)`. `ring_static` pins the GlowRing at its start frame (visual diff).
pub fn toast_view_with(p: &ThemePalette, t: &Toast, on_action: Option<Rc<dyn Fn()>>, ring_static: bool) -> View {
    let body = if t.action_label.is_some() {
        let ring = if ring_static { glow_ring_body(p, 26.0, 14.0, Some(7.0), false) } else { glow_ring(26.0, 14.0, Some(7.0)) };
        let button = match (&t.action_label, on_action) {
            (Some(label), Some(f)) => Some(
                Button::new(
                    move || f(),
                    Text::new(label.as_str())
                        .font(sage_font(12.0, FontWeight::Semibold))
                        .foreground(p.on_accent)
                        .padding_edges(Edges::VERTICAL, 6.0)
                        .padding_edges(Edges::HORIZONTAL, 12.0)
                        .background(RoundedRectangle::new(Radius::SM).fill(p.ac)),
                )
                .button_style(ButtonStyle::Plain),
            ),
            _ => None,
        };
        HStack::new(views![
            ring,
            VStack::new(views![
                Text::new(t.text.as_str()).font(sage_font(12.5, FontWeight::Semibold)).foreground(p.tx),
                t.subtitle.as_deref().map(|s| Text::new(s).font(Font::system_mono(11.0, FontWeight::Regular)).foreground(p.tx3)),
            ])
            .alignment(HAlign::Leading)
            .spacing(2.0),
            button,
        ])
        .spacing(12.0)
        .padding_edges(Edges::VERTICAL, 11.0)
        .padding_edges(Edges::LEADING, 15.0)
        .padding_edges(Edges::TRAILING, 13.0)
    } else {
        HStack::new(views![
            Text::new(t.icon.as_str()).font(sage_font(15.0, FontWeight::Regular)).foreground(icon_color(p, t.kind)),
            Text::new(t.text.as_str()).sage_type(SageTextStyle::Ui).foreground(p.tx),
        ])
        .spacing(11.0)
        .padding_edges(Edges::VERTICAL, 13.0)
        .padding_edges(Edges::HORIZONTAL, 17.0)
    };
    body.frame(FrameSpec::new().max_width(TOAST_MAX_WIDTH).alignment(Alignment::LEADING))
        .fixed_size_axes(true, false)
        .background(RoundedRectangle::new(Radius::LG).fill(p.bg2))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(border_color(p, t), 1.0))
        .sage_elevation(p)
}

/// `ToastView(toast, onAction:)` with the live GlowRing.
pub fn toast_view(t: &Toast, on_action: Option<Rc<dyn Fn()>>) -> View {
    toast_view_with(&palette(), t, on_action, false)
}

/// `ToastHost` — the current toast bottom-right (padding 24), in/out `.move(edge: .trailing) +
/// .opacity` with `SageMotion.pop`; only actionable toasts take clicks.
pub fn toast_host(current: Option<&Toast>, on_action: Option<Rc<dyn Fn()>>) -> View {
    let toast = current.map(|t| {
        toast_view(t, if t.action_label.is_some() { on_action.clone() } else { None })
            .padding(24.0)
            .transition(Transition::move_edge(Edge::Trailing).combined(Transition::opacity()))
            .id(t.id)
            .allows_hit_testing(t.action_label.is_some())
    });
    ZStack::new(views![Color::CLEAR.into_view().allows_hit_testing(false), toast])
        .alignment(Alignment::BOTTOM_TRAILING)
        .animation(SageMotion::pop(), current.map(|t| t.id))
}
