//! `Foundation/Motion.swift` — animation curves and the skeleton shimmer.
//!
//! Repeat-forever loops (shimmer here; spinner, GlowRing, AIGlowBorder, AskSagePill border,
//! OnboardingBackground elsewhere) are `repeat_forever` animations of transform/opacity/gradient
//! properties: kit-ui installs them as Core Animation animations once, on appear, and the render
//! server runs them — no main-thread timer, no per-frame layout (rule 8).

use kit_ui::prelude::*;

use crate::tokens::ThemePalette;

/// `SageMotion` — the four design-system curves.
pub struct SageMotion;

impl SageMotion {
    /// A pane and the content it pushes share a clock and easing profile.
    pub const PANE_DURATION: f64 = 0.26;
    pub fn pane(opening: bool) -> Animation {
        if opening {
            Animation::timing_curve(0.28, 0.65, 0.25, 1.0, Self::PANE_DURATION)
        } else {
            Animation::timing_curve(0.32, 0.0, 0.22, 1.0, Self::PANE_DURATION - 0.035)
        }
    }
    /// `pop` = `spring(response: 0.32, dampingFraction: 0.78)`.
    pub fn pop() -> Animation {
        Animation::spring(0.32, 0.78)
    }
    /// `fade` = `easeOut(duration: 0.25)`.
    pub fn fade() -> Animation {
        Animation::ease_out(0.25)
    }
    /// `quick` = `easeOut(duration: 0.14)`.
    pub fn quick() -> Animation {
        Animation::ease_out(0.14)
    }
    /// `smooth` = `easeInOut(duration: 0.2)`.
    pub fn smooth() -> Animation {
        Animation::ease_in_out(0.2)
    }
}

/// Shimmer loop period (`linear(duration: 1.4).repeatForever(autoreverses: false)`).
pub const SHIMMER_PERIOD: f64 = 1.4;

/// The shimmer overlay at a fixed `phase` (−1 … 1): a `.clear → tx 6 % → .clear` band 60 % of the
/// width, offset `phase × width × 1.6`, clipped to the content.
pub fn shimmer_body(content: View, p: &ThemePalette, phase: f64) -> View {
    shimmer_band(content, p, Some(phase))
}

fn shimmer_band(content: View, p: &ThemePalette, phase: Option<f64>) -> View {
    let tx = p.tx;
    content
        .overlay(GeometryReader::new(move |geo: &GeometryProxy| {
            let w = geo.size().width;
            let band = Rectangle::new()
                .fill(LinearGradient::new(
                    Gradient::colors(vec![Color::CLEAR, tx.opacity(0.06), Color::CLEAR]),
                    UnitPoint::LEADING,
                    UnitPoint::TRAILING,
                ))
                .width(w * 0.6);
            match phase {
                Some(phase) => band.offset(phase * w * 1.6, 0.0),
                None => band.horizontal_loop(w * 1.6, SHIMMER_PERIOD),
            }
        }))
        .clipped()
}

/// `.shimmer(palette)` — skeleton shimmer (phase −1 → 1 on appear, CA loop).
pub fn shimmer(content: impl IntoView, p: ThemePalette) -> View {
    shimmer_band(content.into_view(), &p, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_match_motion_swift() {
        assert_eq!(SageMotion::pop(), Animation::spring(0.32, 0.78));
        assert_eq!(SageMotion::fade(), Animation::ease_out(0.25));
        assert_eq!(SageMotion::quick(), Animation::ease_out(0.14));
        assert_eq!(SageMotion::smooth(), Animation::ease_in_out(0.2));
    }
}
