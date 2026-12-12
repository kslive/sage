//! Tokens: `Foundation/Color+Hex.swift`, `Foundation/Layout.swift`, `Theme/ThemePalette.swift`,
//! `Theme/ThemeEnvironment.swift`, `DesignSystem.swift`.
//!
//! The palette is an explicit value per theme (dark/light × accent), exactly like Swift's
//! `ThemePalette`. Swift hands it down with `@Environment(\.palette)`; here the app installs the
//! current palette once per theme/appearance change ([`SageTheme::apply`]) and components read it
//! with [`palette()`] while building (main thread only, like every kit-ui view).

use std::cell::Cell;

use kit_ui::prelude::*;
use sage_core::theme::{AccentPreset, ThemeState};

/// `Color(hex:)` — `#RGB`, `#RRGGBB` or `#RRGGBBAA` (`#` and surrounding whitespace optional),
/// sRGB. Like Swift's `Scanner.scanHexInt64`, the longest valid hex prefix is read; anything
/// else is 0 (opaque black for the 6-digit branch).
pub fn hex(s: &str) -> Color {
    let t = s.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    let digits: String = t.chars().take_while(char::is_ascii_hexdigit).collect();
    let v = u64::from_str_radix(&digits, 16).unwrap_or(0);
    match t.chars().count() {
        3 => Color::srgb(
            ((v >> 8) & 0xF) as f64 / 15.0,
            ((v >> 4) & 0xF) as f64 / 15.0,
            (v & 0xF) as f64 / 15.0,
            1.0,
        ),
        8 => Color::srgb(
            ((v >> 24) & 0xFF) as f64 / 255.0,
            ((v >> 16) & 0xFF) as f64 / 255.0,
            ((v >> 8) & 0xFF) as f64 / 255.0,
            (v & 0xFF) as f64 / 255.0,
        ),
        _ => Color::srgb(
            ((v >> 16) & 0xFF) as f64 / 255.0,
            ((v >> 8) & 0xFF) as f64 / 255.0,
            (v & 0xFF) as f64 / 255.0,
            1.0,
        ),
    }
}

/// Opaque sRGB from `0xRRGGBB` (const twin of [`hex`] for literal tokens).
pub const fn rgb(v: u32) -> Color {
    Color::rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `DesignSystem.windowSize` — default main window size (1180×760).
pub const WINDOW_SIZE: Size = Size { width: 1180.0, height: 760.0 };

/// `Spacing` — 4-base spacing scale.
pub struct Spacing;

impl Spacing {
    pub const XS2: f64 = 4.0;
    pub const XS: f64 = 8.0;
    pub const SM: f64 = 12.0;
    pub const MD: f64 = 16.0;
    pub const LG: f64 = 20.0;
    pub const XL: f64 = 24.0;
    pub const XL2: f64 = 32.0;
    pub const XL3: f64 = 40.0;
    pub const XL4: f64 = 48.0;
}

/// `Radius` — corner radii.
pub struct Radius;

impl Radius {
    pub const XS: f64 = 6.0;
    pub const SM: f64 = 8.0;
    pub const MD: f64 = 9.0;
    pub const LG: f64 = 11.0;
    pub const XL: f64 = 14.0;
    pub const PILL: f64 = 22.0;
    pub const ROUND: f64 = 999.0;
}

/// `ThemePalette` — every colour token of one theme (values from Sage-Design-System).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemePalette {
    pub bg: Color,
    pub bg1: Color,
    pub bg2: Color,
    pub bg3: Color,
    /// Hover fill.
    pub bgh: Color,
    /// Input fill.
    pub inp: Color,
    pub bd: Color,
    pub bd2: Color,
    pub tx: Color,
    pub tx2: Color,
    pub tx3: Color,
    pub ac: Color,
    /// Accent soft (13 % dark / 10 % light).
    pub acs: Color,
    pub error: Color,
    /// Onboarding top glow.
    pub ob_top: Color,
    pub menubar: Color,
    pub shadow: Color,
    pub shadow_radius: f64,
    pub shadow_y: f64,
    pub is_dark: bool,
    /// Text on the accent fill (dark on green in dark mode, white in light).
    pub on_accent: Color,
    /// Accent preset id (stable identity, see [`ThemePalette::key`]).
    pub accent_id: &'static str,
    pub traffic_close: Color,
    pub traffic_min: Color,
    pub traffic_zoom: Color,
}

impl ThemePalette {
    /// `ThemePalette.dark(accent:)`.
    pub fn dark(accent: AccentPreset) -> ThemePalette {
        let ac = hex(accent.dark_hex);
        ThemePalette {
            bg: rgb(0x08090A),
            bg1: rgb(0x0B0C0D),
            bg2: rgb(0x101113),
            bg3: rgb(0x17181B),
            bgh: Color::white(1.0, 0.045),
            inp: rgb(0x1B1D20),
            bd: Color::white(1.0, 0.08),
            bd2: Color::white(1.0, 0.13),
            tx: rgb(0xF7F8F8),
            tx2: rgb(0x9499A1),
            tx3: rgb(0x6A6F78),
            ac,
            acs: ac.opacity(0.13),
            error: rgb(0xFF8A8A),
            ob_top: rgb(0x0F1417),
            menubar: Color::srgb(12.0 / 255.0, 13.0 / 255.0, 14.0 / 255.0, 0.7),
            shadow: Color::BLACK.opacity(0.55),
            shadow_radius: 24.0,
            shadow_y: 14.0,
            is_dark: true,
            on_accent: rgb(0x04140C),
            accent_id: accent.id,
            traffic_close: rgb(0xFF5F57),
            traffic_min: rgb(0xFEBC2E),
            traffic_zoom: rgb(0x28C840),
        }
    }

    /// `ThemePalette.light(accent:)`.
    pub fn light(accent: AccentPreset) -> ThemePalette {
        let ac = hex(accent.light_hex);
        ThemePalette {
            bg: rgb(0xFFFFFF),
            bg1: rgb(0xFBFBFA),
            bg2: rgb(0xFFFFFF),
            bg3: rgb(0xEEEEEC),
            bgh: Color::white(0.0, 0.04),
            inp: rgb(0xF4F4F3),
            bd: Color::white(0.0, 0.09),
            bd2: Color::white(0.0, 0.15),
            tx: rgb(0x1C1D1F),
            tx2: rgb(0x62666C),
            tx3: rgb(0x9AA0A6),
            ac,
            acs: ac.opacity(0.10),
            error: rgb(0xEB5757),
            ob_top: rgb(0xEEF1EE),
            menubar: Color::srgb(12.0 / 255.0, 13.0 / 255.0, 14.0 / 255.0, 0.72),
            shadow: Color::BLACK.opacity(0.14),
            shadow_radius: 24.0,
            shadow_y: 14.0,
            is_dark: false,
            on_accent: Color::WHITE,
            accent_id: accent.id,
            traffic_close: rgb(0xFF5F57),
            traffic_min: rgb(0xFEBC2E),
            traffic_zoom: rgb(0x28C840),
        }
    }

    /// Palette for a resolved scheme.
    pub fn for_scheme(scheme: ColorScheme, accent: AccentPreset) -> ThemePalette {
        match scheme {
            ColorScheme::Dark => ThemePalette::dark(accent),
            ColorScheme::Light => ThemePalette::light(accent),
        }
    }

    /// The colour scheme this palette is drawn in.
    pub fn scheme(&self) -> ColorScheme {
        if self.is_dark { ColorScheme::Dark } else { ColorScheme::Light }
    }

    /// `key` — stable theme identity `"d_green"` / `"l_blue"`: changes with the scheme or the
    /// accent; use as `.id(palette.key())` for natives that cache their colours.
    pub fn key(&self) -> String {
        format!("{}_{}", if self.is_dark { "d" } else { "l" }, self.accent_id)
    }
}

impl Default for ThemePalette {
    /// `PaletteKey.defaultValue` = `.dark(accent: .green)`.
    fn default() -> Self {
        ThemePalette::dark(AccentPreset::GREEN)
    }
}

thread_local! {
    static PALETTE: Cell<ThemePalette> = Cell::new(ThemePalette::default());
}

/// `@Environment(\.palette)` — the palette components draw with (main thread).
pub fn palette() -> ThemePalette {
    PALETTE.with(Cell::get)
}

/// Installs `p` as the current palette without scheduling a render (catalog cases, previews,
/// tests). Apps use [`SageTheme::apply`].
pub fn set_palette(p: ThemePalette) {
    PALETTE.with(|c| c.set(p));
}

/// Runs `f` with `p` as the current palette, restoring the previous one afterwards.
pub fn with_palette<R>(p: ThemePalette, f: impl FnOnce() -> R) -> R {
    let prev = palette();
    set_palette(p);
    let r = f();
    set_palette(prev);
    r
}

/// `SageThemeContainer` — resolves the theme state into the palette and the hosts' forced colour
/// scheme. The palette depends only on `mode` + `accent` (+ the system appearance in `auto`), never
/// on a host's colour scheme, so a switch applies on the first click (1.1.0 fix).
pub struct SageTheme;

impl SageTheme {
    /// Palette for `state` given the system appearance (`palette(systemDark:)`).
    pub fn palette_for(state: &ThemeState, system_dark: bool) -> ThemePalette {
        if state.is_dark_resolved(system_dark) {
            ThemePalette::dark(state.accent)
        } else {
            ThemePalette::light(state.accent)
        }
    }

    /// `.preferredColorScheme(theme.preferredColorScheme)`: `Some` = forced, `None` = follow system.
    /// Pass to `Host::set_color_scheme` / `MainWindow::set_appearance`.
    pub fn preferred_color_scheme(state: &ThemeState) -> Option<ColorScheme> {
        state.preferred_dark().map(|d| if d { ColorScheme::Dark } else { ColorScheme::Light })
    }

    /// Installs the palette for `state` and schedules a re-render when it changed. Call at launch,
    /// on every theme/accent change and on `AppleInterfaceThemeChangedNotification` (auto mode).
    pub fn apply(state: &ThemeState, system_dark: bool) -> ThemePalette {
        let p = SageTheme::palette_for(state, system_dark);
        if palette() != p {
            set_palette(p);
            kit_ui::invalidate();
        }
        p
    }
}

/// Elevation / hover modifiers of the design system, available on every view.
pub trait SageViewExt: IntoView + Sized {
    /// `sageElevation(palette)` — popover/menu level shadow.
    fn sage_elevation(self, p: &ThemePalette) -> View {
        self.shadow(p.shadow, p.shadow_radius, 0.0, p.shadow_y)
    }

    /// `sageElevationLow()` — card shadow (black 12 %, r 8, y 4).
    fn sage_elevation_low(self) -> View {
        self.shadow(Color::BLACK.opacity(0.12), 8.0, 0.0, 4.0)
    }

    /// `hoverHighlight(color, radius:)` — rounded fill behind the content while hovered.
    fn hover_highlight(self, color: Color, radius: f64) -> View {
        let content = self.into_view();
        stateful(move |scope| {
            let hovering = scope.state(|| false);
            let h = hovering.clone();
            hover_highlight_body(content.clone(), color, radius, hovering.get()).on_hover(move |v| h.set(v))
        })
    }
}

impl<T: IntoView> SageViewExt for T {}

/// `HoverHighlight` body at a fixed hover state (previews / visual diff).
pub fn hover_highlight_body(content: View, color: Color, radius: f64, hovering: bool) -> View {
    content.background(RoundedRectangle::new(radius).fill(if hovering { color } else { Color::CLEAR }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ThemePaletteTests.swift (9)
    #[test]
    fn test_dark_and_light_flags() {
        assert!(ThemePalette::dark(AccentPreset::GREEN).is_dark);
        assert!(!ThemePalette::light(AccentPreset::GREEN).is_dark);
    }

    #[test]
    fn test_equatable_same_construction_equal() {
        assert_eq!(ThemePalette::dark(AccentPreset::GREEN), ThemePalette::dark(AccentPreset::GREEN));
        assert_eq!(ThemePalette::light(AccentPreset::BLUE), ThemePalette::light(AccentPreset::BLUE));
    }

    #[test]
    fn test_dark_differs_from_light() {
        assert_ne!(ThemePalette::dark(AccentPreset::GREEN), ThemePalette::light(AccentPreset::GREEN));
    }

    #[test]
    fn test_different_accent_differs_in_tokens() {
        assert_ne!(ThemePalette::dark(AccentPreset::GREEN), ThemePalette::dark(AccentPreset::BLUE));
        assert_ne!(ThemePalette::light(AccentPreset::CORAL), ThemePalette::light(AccentPreset::PURPLE));
    }

    #[test]
    fn test_all_accents_produce_consistent_mode() {
        for a in AccentPreset::ALL {
            assert!(ThemePalette::dark(a).is_dark);
            assert!(!ThemePalette::light(a).is_dark);
        }
    }

    #[test]
    fn test_key_differs_between_dark_and_light() {
        assert_ne!(ThemePalette::dark(AccentPreset::GREEN).key(), ThemePalette::light(AccentPreset::GREEN).key());
    }

    #[test]
    fn test_key_differs_between_accents() {
        assert_ne!(ThemePalette::dark(AccentPreset::GREEN).key(), ThemePalette::dark(AccentPreset::BLUE).key());
    }

    #[test]
    fn test_key_stable_for_same_theme() {
        assert_eq!(ThemePalette::dark(AccentPreset::GREEN).key(), ThemePalette::dark(AccentPreset::GREEN).key());
    }

    #[test]
    fn test_key_encodes_mode_and_accent() {
        assert_eq!(ThemePalette::dark(AccentPreset::GREEN).key(), "d_green");
        assert_eq!(ThemePalette::light(AccentPreset::GREEN).key(), "l_green");
    }

    #[test]
    fn hex_forms_match_color_hex_swift() {
        assert_eq!(hex("#4CC38A"), rgb(0x4CC38A));
        assert_eq!(hex("4CC38A"), rgb(0x4CC38A));
        assert_eq!(hex(" #fff "), Color::srgb(1.0, 1.0, 1.0, 1.0));
        assert_eq!(hex("#00000080"), Color::srgb(0.0, 0.0, 0.0, 128.0 / 255.0));
        assert_eq!(hex("zz"), Color::srgb(0.0, 0.0, 0.0, 1.0));
    }

    #[test]
    fn palette_values_match_spec_table() {
        let d = ThemePalette::dark(AccentPreset::GREEN);
        assert_eq!(d.acs, hex("#4CC38A").opacity(0.13));
        assert_eq!(d.bgh, Color::srgb(1.0, 1.0, 1.0, 0.045));
        let l = ThemePalette::light(AccentPreset::CORAL);
        assert_eq!(l.ac, hex("#C2434F"));
        assert_eq!(l.acs, hex("#C2434F").opacity(0.10));
        assert_eq!(l.on_accent, Color::WHITE);
    }

    #[test]
    fn theme_apply_resolves_auto_and_forced() {
        use sage_core::theme::AppTheme;
        let s = ThemeState { mode: AppTheme::Auto, accent: AccentPreset::BLUE };
        assert!(SageTheme::palette_for(&s, true).is_dark);
        assert!(!SageTheme::palette_for(&s, false).is_dark);
        assert_eq!(SageTheme::preferred_color_scheme(&s), None);
        let s = ThemeState { mode: AppTheme::Light, accent: AccentPreset::BLUE };
        assert!(!SageTheme::palette_for(&s, true).is_dark);
        assert_eq!(SageTheme::preferred_color_scheme(&s), Some(ColorScheme::Light));
        with_palette(ThemePalette::light(AccentPreset::SAND), || assert_eq!(palette().key(), "l_sand"));
        assert_eq!(palette().key(), "d_green");
    }
}
