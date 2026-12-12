//! `Components/Progress.swift` — `CircularProgress`, `LinearProgress`, `SkeletonBar`, `SageSpinner`,
//! `GlowRing`, `TypingDots`.

use kit_ui::prelude::*;

use crate::icons::spark_mark;
use crate::motion::{SageMotion, shimmer, shimmer_body};
use crate::tokens::{ThemePalette, palette};

/// `CircularProgress(fraction:, diameter: 118, lineWidth: 6, showError:)` — onboarding download
/// ring with the percentage (or ⚠️) in the middle; the arc animates with `SageMotion.fade`.
pub fn circular_progress(fraction: f64, diameter: f64, line_width: f64, show_error: bool) -> View {
    let p = palette();
    let center = if show_error {
        Text::new("⚠️").font(Font::system(diameter * 0.25, FontWeight::Regular)).into_view()
    } else {
        Text::new(format!("{}%", (fraction * 100.0).round() as i64))
            .font(Font::system(diameter * 0.2, FontWeight::Bold).monospaced_digit())
            .foreground(p.tx)
            .into_view()
    };
    ZStack::new(views![
        Circle::new().stroke(p.bd, StrokeStyle::width(line_width)),
        Circle::new()
            .trim(0.0, fraction.max(0.001))
            .stroke(p.ac, StrokeStyle::round(line_width))
            .rotation_effect(Angle::degrees(-90.0))
            .animation(SageMotion::fade(), fraction.to_bits()),
        center,
    ])
    .frame(FrameSpec::fixed(diameter, diameter))
}

/// `LinearProgress(fraction:, height: 5)` — capsule track `bg3` + accent fill, fade-animated.
pub fn linear_progress(fraction: f64, height: f64) -> View {
    let p = palette();
    GeometryReader::new(move |geo: &GeometryProxy| {
        ZStack::new(views![
            Capsule::new().fill(p.bg3),
            Capsule::new().fill(p.ac).width((geo.size().width * fraction).max(0.0)),
        ])
        .alignment(Alignment::LEADING)
    })
    .height(height)
    .animation(SageMotion::fade(), fraction.to_bits())
}

/// `SkeletonBar(width:, height: 11, animated: true)` — rounded `bg3` placeholder with the shimmer.
pub fn skeleton_bar(width: Option<f64>, height: f64, animated: bool) -> View {
    let p = palette();
    let bar = RoundedRectangle::new(5.0).fill(p.bg3).frame(FrameSpec { width, ..FrameSpec::new().height(height) });
    if animated { shimmer(bar, p) } else { bar }
}

/// [`skeleton_bar`] with the shimmer frozen at `phase` (visual diff).
pub fn skeleton_bar_at(p: &ThemePalette, width: Option<f64>, height: f64, phase: f64) -> View {
    let bar = RoundedRectangle::new(5.0).fill(p.bg3).frame(FrameSpec { width, ..FrameSpec::new().height(height) });
    shimmer_body(bar, p, phase)
}

/// `SageSpinner` revolution period.
pub const SPINNER_PERIOD: f64 = 0.9;

/// `SageSpinner` at a fixed rotation (degrees).
pub fn sage_spinner_body(size: f64, color: Color, rotation_deg: f64) -> View {
    Circle::new()
        .trim(0.0, 0.4)
        .stroke(color, StrokeStyle::round(2.4))
        .frame(FrameSpec::fixed(size, size))
        .rotation_effect(Angle::degrees(rotation_deg))
}

/// `SageSpinner(size: 16, color: nil)` — 40 % arc, linear 0.9 s revolution (CA loop).
pub fn sage_spinner(size: f64, color: Option<Color>) -> View {
    let color = color.unwrap_or_else(|| palette().ac);
    Circle::new()
        .trim(0.0, 0.4)
        .stroke(color, StrokeStyle::round(2.4))
        .frame(FrameSpec::fixed(size, size))
        .rotation_loop(SPINNER_PERIOD)
}

/// `GlowRing` half-period (`easeInOut(0.9)` autoreversing → 1.8 s cycle, mockup `rglow`).
pub const GLOW_RING_HALF_PERIOD: f64 = 0.9;

/// `GlowRing` at a fixed phase (`on` = expanded/faded end of the loop).
pub fn glow_ring_body(p: &ThemePalette, size: f64, spark_size: f64, corner: Option<f64>, on: bool) -> View {
    let corner = corner.unwrap_or(size / 2.0);
    ZStack::new(views![
        RoundedRectangle::new(corner)
            .stroke(p.ac, StrokeStyle::width(1.5))
            .frame(FrameSpec::fixed(size, size))
            .scale_effect(if on { 1.6 } else { 1.0 })
            .opacity(if on { 0.0 } else { 0.55 }),
        RoundedRectangle::new(corner).fill(p.acs).frame(FrameSpec::fixed(size, size)),
        spark_mark(spark_size, p.ac),
    ])
    .into_view()
}

/// `GlowRing(size: 15, sparkSize: 9, corner: nil)` — spark in an `acs` disc with a ring that
/// expands (×1.6) and fades (.55 → 0), easeInOut 0.9 s autoreversing, CA loop. `corner = size/2`
/// → circle (row badge); smaller → rounded square (toast).
pub fn glow_ring(size: f64, spark_size: f64, corner: Option<f64>) -> View {
    let p = palette();
    stateful(move |scope| {
        let on = scope.state(|| false);
        let (start, stop) = (on.clone(), on.clone());
        glow_ring_body(&p, size, spark_size, corner, on.get())
            .animation(Animation::ease_in_out(GLOW_RING_HALF_PERIOD).repeat_forever(true), on.get())
            .on_appear(move || start.set(true))
            .on_disappear(move || stop.set(false))
    })
}

/// `TypingDots` step (Swift `Task.sleep(300 ms)` + `easeInOut(0.3)`).
pub const TYPING_DOTS_STEP: f64 = 0.3;

/// `TypingDots` at a fixed active dot.
pub fn typing_dots_body(color: Color, phase: usize) -> View {
    HStack::new(
        (0..3)
            .map(|i| {
                Circle::new()
                    .fill(color)
                    .frame(FrameSpec::fixed(6.0, 6.0))
                    .opacity(if phase == i { 1.0 } else { 0.25 })
                    .offset(0.0, if phase == i { -3.0 } else { 0.0 })
            })
            .collect(),
    )
    .spacing(5.0)
    .into_view()
}

/// `TypingDots(color: nil)` — «печатает…»: the active dot (opacity 1, lifted 3 pt) moves every
/// 300 ms with easeInOut 0.3. Swift drives it from a `.task` loop on the main actor (phase += 1
/// every 300 ms); here each dot runs the same steady-state timeline as one Core Animation loop on
/// the render server (0 % main thread): rise 0.3 s, fall 0.3 s, rest 0.3 s, dot `i` delayed by
/// `i × 0.3 s`. Started once on appear. After appear the layer model is Swift's phase 0 (dot 0 lit,
/// dots 1–2 at rest), so model-state snapshots match `ImageRenderer`: dot 0 loops from rest to
/// its lit model (`repeat_forever_rest`, holds rest), dots 1–2 rest on their model and visit the
/// lit state (`repeat_forever_visit`). Only the first 0.3 s differ from 1.1.0 (dot 0 rises instead
/// of starting lit).
pub fn typing_dots(color: Option<Color>) -> View {
    let color = color.unwrap_or_else(|| palette().tx3);
    stateful(move |scope| {
        let on = scope.state(|| false);
        let (start, stop) = (on.clone(), on.clone());
        let on = on.get();
        HStack::new(
            (0..3)
                .map(|i| {
                    let base = Animation::ease_in_out(TYPING_DOTS_STEP);
                    let (lit, anim) = if i == 0 {
                        (on, base.repeat_forever_rest(true, TYPING_DOTS_STEP))
                    } else {
                        (!on, base.repeat_forever_visit(TYPING_DOTS_STEP))
                    };
                    Circle::new()
                        .fill(color)
                        .frame(FrameSpec::fixed(6.0, 6.0))
                        .opacity(if lit { 1.0 } else { 0.25 })
                        .offset(0.0, if lit { -3.0 } else { 0.0 })
                        .animation(anim.delay(TYPING_DOTS_STEP * i as f64), on)
                })
                .collect(),
        )
        .spacing(5.0)
        .on_appear(move || start.set(true))
        .on_disappear(move || stop.set(false))
    })
}
