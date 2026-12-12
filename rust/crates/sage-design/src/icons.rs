//! Icons: `Icons/SageIcons.swift` (brand SVG paths, GearIcon, SparkLogo, SparkMark, AppMark) and
//! `Icons/LineIcons.swift` (`SageGlyph` line icons). Everything else in the UI is SF Symbols
//! (`Image::system`).

use kit_ui::prelude::*;

use crate::svg::svg_shape;
use crate::tokens::hex;

/// `SageIcons` — exact SVG paths from the mockup.
pub struct SageIcons;

impl SageIcons {
    /// Logo spark (4-point sparkle with thin rays), viewBox 24.
    pub const SPARK_LOGO: &'static str = concat!(
        "M12 1.6c.2 4.6 1.3 6.9 3.6 8.2c1.6.9 3.6 1.4 6.8 2.2c-3.2.8-5.2 1.3-6.8 2.2",
        "c-2.3 1.3-3.4 3.6-3.6 8.2c-.2-4.6-1.3-6.9-3.6-8.2c-1.6-.9-3.6-1.4-6.8-2.2",
        "c3.2-.8 5.2-1.3 6.8-2.2C10.7 8.5 11.8 6.2 12 1.6Z"
    );

    /// Spark for buttons / AI (slightly fuller), viewBox 24.
    pub const SPARK: &'static str = concat!(
        "M12 2c.2 4 1.1 6 3.1 7.1c1.4.8 3.1 1.2 5.9 1.9c-2.8.7-4.5 1.1-5.9 1.9",
        "C13.1 14 12.2 16 12 20c-.2-4-1.1-6-3.1-7.1c-1.4-.8-3.1-1.2-5.9-1.9",
        "c2.8-.7 4.5-1.1 5.9-1.9C10.9 8 11.8 6 12 2Z"
    );

    /// GitHub octocat (viewBox 16, fill).
    pub const GITHUB_MARK: &'static str = concat!(
        "M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49",
        "-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82",
        ".72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15",
        "-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82",
        ".44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2",
        " 0 .21.15.46.55.38L16 8c0-4.42-3.58-8-8-8z"
    );

    /// Gear outline (viewBox 16, stroke); the centre is a separate dot.
    pub const GEAR_COG: &'static str = concat!(
        "M13.3 8c0-.4 0-.7-.1-1l1.3-1-1.5-2.6-1.6.6c-.5-.4-1-.7-1.6-.9L9.5 1.5h-3l-.3 1.6",
        "c-.6.2-1.1.5-1.6.9l-1.6-.6L1 6l1.3 1c-.1.3-.1.6-.1 1s0 .7.1 1L1 11l1.5 2.6 1.6-.6",
        "c.5.4 1 .7 1.6.9l.3 1.6h3l.3-1.6c.6-.2 1.1-.5 1.6-.9l1.6.6L15 11l-1.3-1c.1-.3.1-.6.1-1z"
    );
}

const VB16: Size = Size { width: 16.0, height: 16.0 };
const VB24: Size = Size { width: 24.0, height: 24.0 };

/// `GearIcon(size:color:)` — gear outline (line width `size × 1.1 / 16`, round joins) + centre dot.
pub fn gear_icon(size: f64, color: Color) -> View {
    let style = StrokeStyle { line_width: size * 1.1 / 16.0, line_join: LineJoin::Round, ..StrokeStyle::width(1.0) };
    ZStack::new(views![
        svg_shape(SageIcons::GEAR_COG, VB16).stroke(color, style),
        Circle::new().fill(color).frame(FrameSpec::fixed(size * 0.25, size * 0.25)),
    ])
    .frame(FrameSpec::fixed(size, size))
}

/// Default brand green of [`spark_logo`] (`#4CC38A`).
pub fn brand_green() -> Color {
    hex("#4CC38A")
}

/// `SparkLogo(size:color:)` — filled logo spark (default 24, `#4CC38A`).
pub fn spark_logo(size: f64, color: Color) -> View {
    svg_shape(SageIcons::SPARK_LOGO, VB24).fill(color).frame(FrameSpec::fixed(size, size))
}

/// `SparkMark(size:color:)` — the ✦ of «Спросить Sage» buttons (default 16).
pub fn spark_mark(size: f64, color: Color) -> View {
    svg_shape(SageIcons::SPARK, VB24).fill(color).frame(FrameSpec::fixed(size, size))
}

/// `SVGShape(githubMark, viewBox: 16)` filled.
pub fn github_mark(size: f64, color: Color) -> View {
    svg_shape(SageIcons::GITHUB_MARK, VB16).fill(color).frame(FrameSpec::fixed(size, size))
}

/// `AppMark(size:)` — app icon squircle (#16201B → #0C0E0F, white 6 % hairline) with the logo
/// spark (54 %, #4CC38A). Default 74.
pub fn app_mark(size: f64) -> View {
    let r = size * 0.27;
    RoundedRectangle::new(r)
        .fill(LinearGradient::new(
            Gradient::colors(vec![hex("#16201B"), hex("#0C0E0F")]),
            UnitPoint::TOP_LEADING,
            UnitPoint::BOTTOM_TRAILING,
        ))
        .overlay(RoundedRectangle::new(r).stroke_border(Color::WHITE.opacity(0.06), 1.0))
        .overlay(spark_logo(size * 0.54, hex("#4CC38A")))
        .frame(FrameSpec::fixed(size, size))
}

/// `SageGlyph` — line icons of the redesign (exact mockup SVG paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SageGlyph {
    Chevron,
    FolderClosed,
    FolderOpen,
    FileDoc,
    Copy,
    Clock,
    ClockLarge,
    Trash,
    Sort,
    ViewList,
    Plus,
    Check,
    Panel,
    // 2.0 chat glyphs (docs/rust-port/mockups/chat/shell.js `<symbol>`s; stroke 1.4 unless noted).
    ChevronDown,
    UpDown,
    Search,
    Pencil,
    Mic,
    ArrowUp,
    ArrowDown,
    Refresh,
    Undo,
    /// Filled (three dots).
    More,
    Close,
    Pin,
    Insert,
    Tag,
    Bulb,
    Commit,
    Warn,
    Quote,
}

impl SageGlyph {
    /// The 1.1.0 `SageGlyph` cases, declaration order (SwiftUI reference cases cover these).
    pub const ALL: [SageGlyph; 13] = [
        SageGlyph::Chevron,
        SageGlyph::FolderClosed,
        SageGlyph::FolderOpen,
        SageGlyph::FileDoc,
        SageGlyph::Copy,
        SageGlyph::Clock,
        SageGlyph::ClockLarge,
        SageGlyph::Trash,
        SageGlyph::Sort,
        SageGlyph::ViewList,
        SageGlyph::Plus,
        SageGlyph::Check,
        SageGlyph::Panel,
    ];

    /// Glyphs added for the 2.0 chat (verified against the chat mockup, not SwiftUI).
    pub const CHAT: [SageGlyph; 18] = [
        SageGlyph::ChevronDown,
        SageGlyph::UpDown,
        SageGlyph::Search,
        SageGlyph::Pencil,
        SageGlyph::Mic,
        SageGlyph::ArrowUp,
        SageGlyph::ArrowDown,
        SageGlyph::Refresh,
        SageGlyph::Undo,
        SageGlyph::More,
        SageGlyph::Close,
        SageGlyph::Pin,
        SageGlyph::Insert,
        SageGlyph::Tag,
        SageGlyph::Bulb,
        SageGlyph::Commit,
        SageGlyph::Warn,
        SageGlyph::Quote,
    ];

    /// Filled instead of stroked.
    pub fn is_filled(self) -> bool {
        self == SageGlyph::More
    }

    pub fn path(self) -> &'static str {
        match self {
            SageGlyph::Chevron => "M6 4l4 4-4 4",
            SageGlyph::FolderClosed => concat!(
                "M2.5 6a1.5 1.5 0 0 1 1.5 -1.5h2.6c.43 0 .84 .18 1.13 .5l.74 .8a1.5 1.5 0 0 0 1.1 .48H16",
                "A1.5 1.5 0 0 1 17.5 7.8V14A1.5 1.5 0 0 1 16 15.5H4A1.5 1.5 0 0 1 2.5 14V6z"
            ),
            SageGlyph::FolderOpen => concat!(
                "M2.5 6.2 3.6 5h3c.43 0 .84 .18 1.13 .5l.74 .8a1.5 1.5 0 0 0 1.1 .48H16",
                "A1.5 1.5 0 0 1 17.5 8.3l-.7 5.9A1.5 1.5 0 0 1 15.3 15.5H4.2a1.5 1.5 0 0 1 -1.49 -1.32L2.5 6.2z"
            ),
            SageGlyph::FileDoc => concat!(
                "M5 2.75h5.1L15.25 7.9V16A1.25 1.25 0 0 1 14 17.25H5A1.25 1.25 0 0 1 3.75 16V4",
                "A1.25 1.25 0 0 1 5 2.75z M9.9 3v4.4h4.4"
            ),
            SageGlyph::Copy => concat!(
                "M7.1 5.5h4.8a1.6 1.6 0 0 1 1.6 1.6v4.8a1.6 1.6 0 0 1 -1.6 1.6H7.1a1.6 1.6 0 0 1 -1.6 -1.6V7.1",
                "a1.6 1.6 0 0 1 1.6 -1.6z M3.5 10.5H3A1.5 1.5 0 0 1 1.5 9V3A1.5 1.5 0 0 1 3 1.5h6A1.5 1.5 0 0 1 10.5 3v.5"
            ),
            SageGlyph::Clock => "M2 8a6 6 0 1 0 12 0a6 6 0 1 0 -12 0M8 5v3l2 1.5",
            SageGlyph::ClockLarge => "M4.5 12.5a7.5 7.5 0 1 0 15 0a7.5 7.5 0 1 0 -15 0M12 9v3.5l2.3 1.6",
            SageGlyph::Trash => "M3.5 5h9M6.5 5V3.5h3V5M5 5l.5 8h5l.5-8",
            SageGlyph::Sort => "M4 2.5v11M4 13.5L2 11.5M4 13.5l2-2M11 13.5v-11M11 2.5L9 4.5M11 2.5l2 2",
            SageGlyph::ViewList => "M3 4.5h10M3 8h10M3 11.5h10",
            SageGlyph::Plus => "M8 3.5v9M3.5 8h9",
            SageGlyph::Check => "M3 8.5l3.2 3L13 4.5",
            SageGlyph::Panel => concat!(
                "M4 2.5h11a2.5 2.5 0 0 1 2.5 2.5v8a2.5 2.5 0 0 1 -2.5 2.5H4a2.5 2.5 0 0 1 -2.5 -2.5V5",
                "a2.5 2.5 0 0 1 2.5 -2.5z M6.5 2.5V15.5"
            ),
            SageGlyph::ChevronDown => "M4 6l4 4 4-4",
            SageGlyph::UpDown => "M5 6l3-3 3 3M5 10l3 3 3-3",
            SageGlyph::Search => "M7 2.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9zM10.3 10.3l3.2 3.2",
            SageGlyph::Pencil => "M10.2 3.3l2.5 2.5-7.2 7.2H3v-2.5z",
            SageGlyph::Mic => "M8 1.8a2.2 2.2 0 0 1 2.2 2.2v3.6a2.2 2.2 0 0 1-4.4 0V4A2.2 2.2 0 0 1 8 1.8zM3.8 7.4a4.2 4.2 0 0 0 8.4 0M8 11.6v2.6",
            SageGlyph::ArrowUp => "M8 13V3.5M4 7.5l4-4 4 4",
            SageGlyph::ArrowDown => "M8 3v9.5M4 8.5l4 4 4-4",
            SageGlyph::Refresh => "M13 8a5 5 0 1 1-1.46-3.54M13 2.5v3h-3",
            SageGlyph::Undo => "M5.5 3.5L2.5 6.5l3 3M2.5 6.5h7a3.5 3.5 0 0 1 0 7H7",
            SageGlyph::More => concat!(
                "M2.8 8a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0M6.8 8a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0",
                "M10.8 8a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0"
            ),
            SageGlyph::Close => "M4.5 4.5l7 7M11.5 4.5l-7 7",
            SageGlyph::Pin => "M5.5 2.5h5M6.6 2.5v3.8L4.3 9h7.4L9.4 6.3V2.5M8 9v4.5",
            SageGlyph::Insert => "M8 2.5v7M5 6.5l3 3 3-3M2.5 10.5v1.5a1.5 1.5 0 0 0 1.5 1.5h8a1.5 1.5 0 0 0 1.5-1.5v-1.5",
            SageGlyph::Tag => "M2.5 3.5v3.9l6.1 6.1 4.9-4.9-6.1-6.1H3.5a1 1 0 0 0-1 1zM5.6 5.6h.01",
            SageGlyph::Bulb => "M6 12h4M6.6 14h2.8M8 2a4 4 0 0 0-2.3 7.3c.4.3.8.8.8 1.3v.4h3v-.4c0-.5.4-1 .8-1.3A4 4 0 0 0 8 2z",
            SageGlyph::Commit => "M1.5 8h4M10.5 8h4M5.5 8a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0",
            SageGlyph::Warn => "M8 2.3l6.2 10.9H1.8zM8 6.5v3M8 11.4v.01",
            SageGlyph::Quote => "M3 4.5h10M3 8h7M3 11.5h8",
        }
    }

    pub fn view_box(self) -> f64 {
        match self {
            SageGlyph::FolderClosed | SageGlyph::FolderOpen | SageGlyph::FileDoc => 20.0,
            SageGlyph::ClockLarge => 24.0,
            SageGlyph::Panel => 18.0,
            _ => 16.0,
        }
    }

    /// Stroke weight in viewBox units.
    pub fn weight(self) -> f64 {
        match self {
            SageGlyph::Chevron => 1.6,
            SageGlyph::FolderClosed | SageGlyph::FolderOpen => 1.4,
            SageGlyph::FileDoc => 1.35,
            SageGlyph::Copy | SageGlyph::Trash | SageGlyph::Sort => 1.3,
            SageGlyph::Clock | SageGlyph::ViewList | SageGlyph::Panel => 1.4,
            SageGlyph::ClockLarge => 1.6,
            SageGlyph::Plus => 1.5,
            SageGlyph::Check => 1.7,
            SageGlyph::ChevronDown | SageGlyph::Close => 1.6,
            SageGlyph::Tag => 1.5,
            _ => 1.4,
        }
    }
}

/// `SageGlyphIcon(glyph, size:color:)` — round-capped stroke, weight scaled to `size` (default 16);
/// filled glyphs ([`SageGlyph::is_filled`]) are filled instead.
pub fn glyph_icon(glyph: SageGlyph, size: f64, color: Color) -> View {
    let vb = glyph.view_box();
    let shape = svg_shape(glyph.path(), Size::new(vb, vb));
    let drawn = if glyph.is_filled() {
        shape.fill(color)
    } else {
        shape.stroke(
            color,
            StrokeStyle { line_width: glyph.weight() * size / vb, line_cap: LineCap::Round, line_join: LineJoin::Round, ..StrokeStyle::width(1.0) },
        )
    };
    drawn.frame(FrameSpec::fixed(size, size))
}
