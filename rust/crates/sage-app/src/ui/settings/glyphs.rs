//! Line glyphs of the Settings redesign (16-pt grid, stroke 1.4, round caps) — the exact paths of the
//! approved mockup (`docs/rust-port/mockups/settings/common.js` `ICONS`, circles/rects rewritten as
//! arcs for the sage-design SVG parser). Drawn with `sage_design::svg_shape`.

use kit_ui::prelude::*;
use sage_design::prelude::svg_shape;

/// A Settings glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    TabGeneral,
    TabAi,
    TabSpeech,
    TabAppearance,
    TabGit,
    TabUpdates,
    TabAbout,
    Mac,
    Cloud,
    Lock,
    Key,
    Refresh,
    Download,
    Trash,
    ChevronRight,
    UpDown,
    Wave,
    MicOff,
    Bolt,
    Markdown,
    Check,
}

/// Circle `(cx, cy, r)` as two SVG arcs (the parser has no `<circle>`).
macro_rules! circle {
    ($cx:literal, $cy:literal, $r:literal, $d:literal) => {
        concat!("M", $cx, " ", $cy, "m-", $r, " 0a", $r, " ", $r, " 0 1 0 ", $d, " 0a", $r, " ", $r, " 0 1 0 -", $d, " 0")
    };
}

impl Glyph {
    /// Stroked path (16 × 16 viewBox).
    pub fn path(self) -> &'static str {
        match self {
            Glyph::TabGeneral => concat!(
                "M2.5 4.5h6M11.5 4.5h2M2.5 8h1.5M7 8h6.5M2.5 11.5h8M13.5 11.5h0",
                circle!("10", "4.5", "1.5", "3"),
                circle!("5.5", "8", "1.5", "3"),
                circle!("12", "11.5", "1.5", "3"),
            ),
            Glyph::TabAi => "M8 1.8c.5 3 1.7 4.6 5.2 6.2-3.5 1.6-4.7 3.2-5.2 6.2-.5-3-1.7-4.6-5.2-6.2 3.5-1.6 4.7-3.2 5.2-6.2z",
            Glyph::TabSpeech => concat!(
                "M8 1.8a2.4 2.4 0 0 1 2.4 2.4v3.2a2.4 2.4 0 0 1 -4.8 0V4.2A2.4 2.4 0 0 1 8 1.8z",
                "M3.2 7.6a4.8 4.8 0 0 0 9.6 0M8 12.4v1.9"
            ),
            Glyph::TabAppearance => circle!("8", "8", "5.8", "11.6"),
            Glyph::TabGit => concat!(
                circle!("4.6", "3.6", "1.5", "3"),
                circle!("4.6", "12.4", "1.5", "3"),
                circle!("11.4", "5.4", "1.5", "3"),
                "M4.6 5.1v5.8M11.4 6.9c0 2.8-6.8 1.9-6.8 4"
            ),
            Glyph::TabUpdates => concat!(circle!("8", "8", "5.8", "11.6"), "M8 5v5.6M5.7 8.4 8 10.7l2.3-2.3"),
            Glyph::TabAbout => concat!(circle!("8", "8", "5.8", "11.6"), "M8 7.3v3.6M8 5.1v.1"),
            Glyph::Mac => "M4.2 3h7.6a1.2 1.2 0 0 1 1.2 1.2v4.6a1.2 1.2 0 0 1 -1.2 1.2H4.2a1.2 1.2 0 0 1 -1.2 -1.2V4.2A1.2 1.2 0 0 1 4.2 3zM1.6 12.6h12.8",
            Glyph::Cloud => "M4.6 12.4h6.8a2.9 2.9 0 0 0 .4-5.8A4 4 0 0 0 4.1 6.9a2.8 2.8 0 0 0 .5 5.5z",
            Glyph::Lock => concat!(
                "M4.9 7h6.2a1.4 1.4 0 0 1 1.4 1.4v3.7a1.4 1.4 0 0 1 -1.4 1.4H4.9a1.4 1.4 0 0 1 -1.4 -1.4V8.4A1.4 1.4 0 0 1 4.9 7z",
                "M5.5 7V5.3a2.5 2.5 0 0 1 5 0V7"
            ),
            Glyph::Key => concat!(circle!("5.3", "10.7", "2.7", "5.4"), "M7.2 8.8l5.3-5.3M10.5 5.5l1.6 1.6"),
            Glyph::Refresh => "M13 8a5 5 0 1 1 -1.5 -3.6M13 2.8v2.6h-2.6",
            Glyph::Download => "M8 2.5v7.5M5 7.2 8 10.2l3-3M3 13h10",
            Glyph::Trash => "M3 4.5h10M6.5 4.5V3h3v1.5M4.4 4.5l.6 8.6c0 .5.4.9.9.9h4.2c.5 0 .9-.4.9-.9l.6-8.6",
            Glyph::ChevronRight => "M6 4l4 4-4 4",
            Glyph::UpDown => "M5 6l3-3 3 3M5 10l3 3 3-3",
            Glyph::Wave => "M2.5 8h1M5 5.5v5M7.5 3.5v9M10 6v4M12.5 7v2",
            Glyph::MicOff => concat!(
                "M10.4 7V4.2a2.4 2.4 0 0 0 -4.6 -1M5.6 6.3v1.4a2.4 2.4 0 0 0 4 1.8M3.2 7.6a4.8 4.8 0 0 0 8 3.6",
                "M12.8 7.6c0 .5-.1 1-.2 1.4M8 12.4v1.9M2.5 2.5l11 11"
            ),
            Glyph::Bolt => "M8.8 1.8 3.8 9h4l-.6 5.2 5-7.2h-4z",
            Glyph::Markdown => concat!(
                "M3.4 3.5h9.2a1.6 1.6 0 0 1 1.6 1.6v5.8a1.6 1.6 0 0 1 -1.6 1.6H3.4a1.6 1.6 0 0 1 -1.6 -1.6V5.1A1.6 1.6 0 0 1 3.4 3.5z",
                "M4.2 10.2V5.8l1.8 2.2 1.8-2.2v4.4M10.6 5.8v4.2M9.2 8.7l1.4 1.4 1.4-1.4"
            ),
            Glyph::Check => "m3.5 8.3 2.8 2.8 6.2-6.2",
        }
    }

    /// Filled part drawn under the stroke (the dark half of the appearance glyph).
    fn fill_path(self) -> Option<&'static str> {
        match self {
            Glyph::TabAppearance => Some("M8 2.2a5.8 5.8 0 0 1 0 11.6z"),
            _ => None,
        }
    }
}

/// `glyph` at `size` pt in `color`; `stroke` = stroke width in the 16-pt grid (1.4 in the mockup,
/// 1.35 for the tab icons).
pub fn glyph(g: Glyph, size: f64, stroke: f64, color: Color) -> View {
    let vb = Size::new(16.0, 16.0);
    let style = StrokeStyle { line_width: stroke * size / 16.0, ..StrokeStyle::round(1.0) };
    let line = svg_shape(g.path(), vb).stroke(color, style);
    let drawn = match g.fill_path() {
        Some(fill) => ZStack::new(views![svg_shape(fill, vb).fill(color), line]).into_view(),
        None => line,
    };
    drawn.frame(FrameSpec::fixed(size, size))
}

/// Tab glyph of a Settings tab.
pub fn tab_glyph(tab: crate::model::SettingsTab) -> Glyph {
    use crate::model::SettingsTab as T;
    match tab {
        T::General => Glyph::TabGeneral,
        T::Ai => Glyph::TabAi,
        T::Speech => Glyph::TabSpeech,
        T::Appearance => Glyph::TabAppearance,
        T::Git => Glyph::TabGit,
        T::Updates => Glyph::TabUpdates,
        T::About => Glyph::TabAbout,
    }
}
