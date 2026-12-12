//! `Components/AIGlowBorder.swift`, `Components/OnboardingBackground.swift`,
//! `Components/ResizeHandle.swift`.

use std::cell::Cell;
use std::rc::Rc;

use kit_ui::prelude::*;

use crate::tokens::{ThemePalette, palette};

/// `AIGlowBorder` sweep revolution (linear 3 s, repeat forever).
pub const AI_GLOW_PERIOD: f64 = 3.0;
/// `AIGlowBorder` active/inactive cross-fade (`easeInOut(0.5)`).
pub const AI_GLOW_TOGGLE: f64 = 0.5;

/// Rotating sweep: accent → 60 % → glint → 60 % → accent (equal end stops: no seam at 0/360).
/// The glint is white 95 % in dark, accent 45 % in light (white would read as a hole).
fn ai_sweep(p: &ThemePalette, rotation_deg: f64) -> AngularGradient {
    let c = p.ac;
    let glint = if p.is_dark { Color::white(1.0, 0.95) } else { c.opacity(0.45) };
    AngularGradient::new(
        Gradient::stops(vec![(c, 0.0), (c.opacity(0.6), 0.22), (glint, 0.5), (c.opacity(0.6), 0.78), (c, 1.0)]),
        UnitPoint::CENTER,
        Angle::degrees(rotation_deg),
    )
}

/// The `AIGlowBorder` overlay at a fixed rotation: three strokes with different blur (wide soft
/// halo 3.5/blur 7/65 %, middle 2/blur 2, crisp 1.1 border) or, inactive, a 1 pt accent 50 % border.
pub fn ai_glow_overlay(p: &ThemePalette, active: bool, corner_radius: f64, rotation_deg: f64) -> View {
    let shape = || RoundedRectangle::new(corner_radius);
    let layers = if active {
        let sweep = ai_sweep(p, rotation_deg);
        views![
            shape().stroke(sweep.clone(), StrokeStyle::width(3.5)).blur(7.0).opacity(0.65),
            shape().stroke(sweep.clone(), StrokeStyle::width(2.0)).blur(2.0),
            shape().stroke_border(sweep, 1.1),
        ]
    } else {
        views![shape().stroke_border(p.ac.opacity(0.5), 1.0)]
    };
    ZStack::new(layers).animation(Animation::ease_in_out(AI_GLOW_TOGGLE), active)
}

/// `.aiGlowBorder(active:cornerRadius:)` — Apple-Intelligence-style border of a working AI: the
/// soft halo shimmers while `active` (angle 0 → 360, linear 3 s, CA loop on the render server).
pub fn ai_glow_border(content: impl IntoView, active: bool, corner_radius: f64) -> View {
    let content = content.into_view();
    stateful(move |scope| {
        let rotation = scope.state(|| 0.0_f64);
        let r = rotation.clone();
        let spin = Rc::new(move || {
            without_animation(|| r.set(0.0));
            with_animation(Animation::linear(AI_GLOW_PERIOD).repeat_forever(false), || r.set(360.0));
        });
        let (on_appear, on_change) = (spin.clone(), spin);
        content
            .clone()
            .overlay(ai_glow_overlay(&palette(), active, corner_radius, rotation.get()))
            .on_appear(move || {
                if active {
                    on_appear()
                }
            })
            .on_change(active, move || {
                if active {
                    on_change()
                }
            })
    })
}

/// `OnboardingBackground` blob loop half-period (`easeInOut(16)` autoreversing).
pub const ONBOARDING_BLOB_HALF_PERIOD: f64 = 16.0;

/// `OnboardingBackground` at a fixed loop end (`animate` false = start, true = far end).
pub fn onboarding_background_body(p: &ThemePalette, animate: bool) -> View {
    let p = *p;
    GeometryReader::new(move |geo: &GeometryProxy| {
        let s = geo.size();
        ZStack::new(views![
            p.bg,
            Rectangle::new().fill(RadialGradient::new(
                Gradient::stops(vec![(p.ob_top, 0.0), (p.bg, 0.55)]),
                UnitPoint::new(0.5, -0.1),
                0.0,
                s.width.max(s.height) * 1.1,
            )),
            Circle::new()
                .fill(RadialGradient::new(Gradient::colors(vec![p.acs, Color::CLEAR]), UnitPoint::CENTER, 0.0, 280.0))
                .frame(FrameSpec::fixed(560.0, 560.0))
                .blur(30.0)
                .offset(
                    if animate { s.width * 0.12 } else { -s.width * 0.10 },
                    if animate { -s.height * 0.06 } else { s.height * 0.12 },
                )
                .scale_effect(if animate { 1.12 } else { 0.9 }),
        ])
        .ignores_safe_area()
    })
    .ignores_safe_area()
}

/// `OnboardingBackground()` — `obTop` radial glow from above + a 560 pt blurred accent blob
/// drifting (offset + scale, easeInOut 16 s autoreversing, CA transform loop).
pub fn onboarding_background() -> View {
    stateful(move |scope| {
        let animate = scope.state(|| false);
        let a = animate.clone();
        onboarding_background_body(&palette(), animate.get()).on_appear(move || {
            with_animation(Animation::ease_in_out(ONBOARDING_BLOB_HALF_PERIOD).repeat_forever(true), || a.set(true))
        })
    })
}

/// `ResizeHandle` hit width.
pub const RESIZE_HANDLE_WIDTH: f64 = 10.0;

/// `ResizeHandle(width:min:max:invert:)` — 10 pt invisible vertical drag strip that resizes a panel
/// (clamped to `min…max`; `invert` for a handle on the panel's LEFT edge). Resize cursor on hover.
pub fn resize_handle(width: Binding<f64>, min: f64, max: f64, invert: bool) -> View {
    let start: Rc<Cell<Option<f64>>> = Rc::new(Cell::new(None));
    let (s1, s2, w) = (start.clone(), start, width);
    Rectangle::new()
        .fill(Color::CLEAR)
        .width(RESIZE_HANDLE_WIDTH)
        .content_shape(Rectangle::new())
        .cursor(Cursor::ResizeLeftRight)
        .gesture(
            DragGesture::new()
                .minimum_distance(1.0)
                .coordinate_space(CoordinateSpace::Global)
                .on_changed(move |v: DragValue| {
                    if s1.get().is_none() {
                        s1.set(Some(w.get()));
                    }
                    let base = s1.get().unwrap_or_else(|| w.get());
                    w.set(resize_width(base, v.location.x - v.start_location.x, min, max, invert));
                })
                .on_ended(move |_| s2.set(None)),
        )
}

/// The clamp of [`resize_handle`] (pure; tested).
pub fn resize_width(base: f64, raw_delta: f64, min: f64, max: f64, invert: bool) -> f64 {
    let delta = if invert { -raw_delta } else { raw_delta };
    (base + delta).max(min).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_clamps_and_inverts() {
        assert_eq!(resize_width(246.0, 30.0, 200.0, 380.0, false), 276.0);
        assert_eq!(resize_width(246.0, 300.0, 200.0, 380.0, false), 380.0);
        assert_eq!(resize_width(246.0, 30.0, 200.0, 380.0, true), 216.0);
        assert_eq!(resize_width(246.0, 90.0, 200.0, 380.0, true), 200.0);
    }
}
