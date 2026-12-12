//! `Components/Controls.swift` (`sagePlaceholder`, `SageToggle`, `SageSegmented`) and
//! `Components/Badge.swift` (`SageBadge`, `StatusDot`).

use std::hash::Hash;
use std::rc::Rc;

use kit_ui::prelude::*;

use crate::motion::SageMotion;
use crate::tokens::{Radius, ThemePalette, palette};

/// `.sagePlaceholder(text, when:)` — theme-coloured placeholder over a field (`tx3`, leading,
/// not hit-testable).
pub fn sage_placeholder(content: impl IntoView, text: &str, show: bool) -> View {
    let p = palette();
    content.overlay_aligned(show.then(|| Text::new(text).foreground(p.tx3).allows_hit_testing(false)), Alignment::LEADING)
}

/// `SageToggle` size.
pub const TOGGLE_SIZE: Size = Size { width: 38.0, height: 22.0 };

/// `SageToggle` body for a given `is_on` (no interaction).
pub fn sage_toggle_body(p: &ThemePalette, is_on: bool) -> View {
    Capsule::new()
        .fill(if is_on { p.ac } else { p.bg3 })
        .frame(FrameSpec::fixed(TOGGLE_SIZE.width, TOGGLE_SIZE.height))
        .overlay_aligned(
            Circle::new()
                .fill(Color::WHITE)
                .frame(FrameSpec::fixed(18.0, 18.0))
                .padding(2.0)
                .shadow(Color::BLACK.opacity(0.2), 1.0, 0.0, 1.0),
            if is_on { Alignment::TRAILING } else { Alignment::LEADING },
        )
}

/// `SageToggle(isOn:)` — 38×22 capsule; tap flips under `SageMotion.smooth` (knob slides, fill
/// cross-fades).
pub fn sage_toggle(is_on: Binding<bool>) -> View {
    let on = is_on.get();
    sage_toggle_body(&palette(), on).cursor(Cursor::PointingHand).on_tap(move || {
        let b = is_on.clone();
        with_animation(SageMotion::smooth(), move || b.set(!b.get()));
    })
}

/// Leading segment icon, drawn in the segment's foreground colour.
pub type SegmentIcon = Rc<dyn Fn(Color) -> View>;

/// `SegmentItem(tag:label:monospaced:)` + 2.0 additions for the engine switcher: a 12×12 leading
/// icon (gap 5) and a disabled look (label `tx3` + trailing 5×5 `tx3` dot; still tappable — the
/// caller decides whether the selection moves).
#[derive(Clone)]
pub struct SegmentItem<T> {
    pub tag: T,
    pub label: String,
    pub monospaced: bool,
    pub icon: Option<SegmentIcon>,
    pub disabled: bool,
}

impl<T> SegmentItem<T> {
    pub fn new(tag: T, label: impl Into<String>) -> SegmentItem<T> {
        SegmentItem { tag, label: label.into(), monospaced: false, icon: None, disabled: false }
    }
    pub fn monospaced(mut self, on: bool) -> Self {
        self.monospaced = on;
        self
    }
    /// Leading 12×12 icon; the closure gets the segment's foreground colour.
    pub fn icon(mut self, icon: impl Fn(Color) -> View + 'static) -> Self {
        self.icon = Some(Rc::new(icon));
        self
    }
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

/// `SageSegmented` segment font: mono 12 medium, else system 12 semibold (selected) / medium.
fn segment_font(monospaced: bool, selected: bool) -> Font {
    if monospaced {
        Font::system_mono(12.0, FontWeight::Medium)
    } else {
        Font::system(12.0, if selected { FontWeight::Semibold } else { FontWeight::Medium })
    }
}

/// `SageSegmented` uses one highlight for the entire strip. `ns` identifies
/// live controls (`None` in static previews), `on_select` handles a segment tap.
pub fn sage_segmented_body<T: Clone + PartialEq + Hash + 'static>(
    p: &ThemePalette,
    items: &[SegmentItem<T>],
    selection: &T,
    accent_selected: bool,
    ns: Option<Namespace>,
    on_select: Option<Rc<dyn Fn(T)>>,
) -> View {
    let strip = |highlight: bool| {
        let segs: Vec<View> = items.iter().map(|item| {
            let selected = item.tag == *selection;
            let fg = if highlight {
                Color::WHITE
            } else if selected && !accent_selected {
                p.tx
            } else if item.disabled {
                p.tx3
            } else {
                p.tx2
            };
            let glyphs = Text::new(item.label.as_str()).font(segment_font(item.monospaced, selected)).line_limit(Some(1));
            let text = if !accent_selected && ns.is_some() {
                // Interpolate the foreground behind a single glyph mask.
                // A cross-fade of two rasterized labels doubles their edges.
                let tint = Rectangle::new().fill(fg).mask(glyphs.clone().foreground(Color::WHITE));
                glyphs.foreground(Color::CLEAR).overlay(tint.allows_hit_testing(false))
            } else {
                glyphs.foreground(fg)
            };
            let label = if item.icon.is_some() || item.disabled {
                HStack::new(views![
                    item.icon.as_ref().map(|f| f(fg).frame(FrameSpec::fixed(12.0, 12.0))),
                    text,
                    item.disabled.then(|| Circle::new().fill(p.tx3).frame(FrameSpec::fixed(5.0, 5.0))),
                ])
                .spacing(5.0)
                .into_view()
            } else {
                text
            };
            let padded = label
                .padding_edges(Edges::VERTICAL, 4.0)
                .padding_edges(Edges::HORIZONTAL, 11.0);
            if highlight {
                return padded;
            }
            let mut seg = padded.content_shape(Rectangle::new());
            if let Some(f) = on_select.clone() {
                let tag = item.tag.clone();
                seg = seg.cursor(Cursor::PointingHand).on_tap(move || {
                    let (f, tag) = (f.clone(), tag.clone());
                    with_animation(SageMotion::smooth(), move || f(tag));
                });
            }
            seg.id(&item.tag)
        }).collect();
        HStack::new(segs).spacing(2.0)
    };
    let thumb = RoundedRectangle::new(Radius::XS);
    let body = if accent_selected {
        // The tint must change *where* the thumb crosses a glyph. Interpolating
        // foregrounds by time leaves dark text on a dark background at both
        // ends, and can hide a skipped segment for several frames.
        let selected = Rectangle::new().fill(p.on_accent).mask(strip(true).fixed_size()).background(p.ac);
        strip(false).selection_overlay(selection, selected, thumb.fill(Color::WHITE))
    } else {
        strip(false).selection_background(selection, thumb.fill(p.bg3))
    };
    body
        .padding(2.0)
        .background(RoundedRectangle::new(Radius::SM).fill(p.bg2))
        .overlay(RoundedRectangle::new(Radius::SM).stroke_border(p.bd, 1.0))
}

/// `SageSegmented(items, selection:, accentSelected:)` — «Превью/Markdown», «A|B», engine
/// switcher: a single thumb slides between segments (smooth 0.2 s).
pub fn sage_segmented<T: Clone + PartialEq + Hash + 'static>(items: Vec<SegmentItem<T>>, selection: Binding<T>, accent_selected: bool) -> View {
    stateful(move |scope| {
        let ns = scope.namespace();
        let sel = selection.clone();
        let on_select: Rc<dyn Fn(T)> = Rc::new(move |t| sel.set(t));
        sage_segmented_body(&palette(), &items, &selection.get(), accent_selected, Some(ns), Some(on_select))
    })
}

/// `SageBadge(text)` — accent pill «Рекомендуем» (system 10.5 semibold, padding 2×8, `acs`).
pub fn sage_badge(text: &str) -> View {
    let p = palette();
    Text::new(text)
        .font(Font::system(10.5, FontWeight::Semibold))
        .foreground(p.ac)
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .background(Capsule::new().fill(p.acs))
}

/// `StatusDot(size: 7, color: nil)` — glowing status dot (`.shadow(color: c, radius: 4)`).
///
/// SwiftUI draws a shape's shadow as the edge profile `0.5·erfc(d / (r·√2))` (d = distance outside
/// the outline, σ = radius) scaled by `min(1, R / r)` for shapes smaller than the blur (probe,
/// ImageRenderer: discs 3–30 pt × radius 2/4/8 — a 9-pt and a 60-pt disc have the same profile at
/// radius 4), whereas a `CALayer` shadow is the true 2-D Gaussian of the disc, ~40 % dimmer around a
/// 9-pt dot. The glow is therefore a radial gradient with SwiftUI's profile under the dot.
pub fn status_dot(size: f64, color: Option<Color>) -> View {
    let c = color.unwrap_or_else(|| palette().ac);
    Circle::new().fill(c).frame(FrameSpec::fixed(size, size)).background(disc_glow(size / 2.0, 4.0, c))
}

/// SwiftUI's `.shadow(color: c, radius: r)` of a disc of radius `disc` as a radial gradient (see
/// [`status_dot`]); the view is larger than the disc and meant for `.background`.
fn disc_glow(disc: f64, r: f64, c: Color) -> View {
    const STOPS: usize = 32;
    let end = disc + 3.5 * r;
    let k = (disc / r).min(1.0);
    let stops = (0..=STOPS)
        .map(|i| {
            let t = i as f64 / STOPS as f64;
            let d = t * end - disc;
            (c.opacity(k * 0.5 * erfc(d / (r * std::f64::consts::SQRT_2))), t)
        })
        .collect();
    Circle::new()
        .fill(RadialGradient::new(Gradient::stops(stops), UnitPoint::CENTER, 0.0, end))
        .frame(FrameSpec::fixed(2.0 * end, 2.0 * end))
        .allows_hit_testing(false)
}

/// Complementary error function (Abramowitz–Stegun 7.1.26, |ε| < 1.5e-7).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * z);
    let poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    let r = poly * (-z * z).exp();
    if x >= 0.0 { r } else { 2.0 - r }
}
