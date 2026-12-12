//! Theme state (`AppTheme.swift`, `ThemeManager.swift` minus SwiftUI): mode + accent preset, persisted in
//! `sage.theme.mode` / `sage.theme.accent`. Palettes/colours live in `sage-design`.

/// Theme mode; `Auto` follows the system appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AppTheme {
    Dark,
    Light,
    #[default]
    Auto,
}

impl AppTheme {
    pub const ALL: [AppTheme; 3] = [AppTheme::Dark, AppTheme::Light, AppTheme::Auto];

    pub fn raw(self) -> &'static str {
        match self {
            AppTheme::Dark => "dark",
            AppTheme::Light => "light",
            AppTheme::Auto => "auto",
        }
    }

    pub fn from_raw(raw: &str) -> Option<AppTheme> {
        AppTheme::ALL.into_iter().find(|m| m.raw() == raw)
    }
}

/// Accent preset (dark/light hex).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccentPreset {
    pub id: &'static str,
    pub dark_hex: &'static str,
    pub light_hex: &'static str,
}

impl AccentPreset {
    pub const GREEN: AccentPreset = AccentPreset {
        id: "green",
        dark_hex: "#4CC38A",
        light_hex: "#16895A",
    };
    pub const BLUE: AccentPreset = AccentPreset {
        id: "blue",
        dark_hex: "#5B8DEF",
        light_hex: "#2563C7",
    };
    pub const SAND: AccentPreset = AccentPreset {
        id: "sand",
        dark_hex: "#C9986A",
        light_hex: "#9C6B3C",
    };
    pub const PURPLE: AccentPreset = AccentPreset {
        id: "purple",
        dark_hex: "#B06AD6",
        light_hex: "#7C3FB0",
    };
    pub const CORAL: AccentPreset = AccentPreset {
        id: "coral",
        dark_hex: "#E0707A",
        light_hex: "#C2434F",
    };

    /// Swatch order of the Appearance section.
    pub const ALL: [AccentPreset; 5] = [
        AccentPreset::GREEN,
        AccentPreset::BLUE,
        AccentPreset::SAND,
        AccentPreset::PURPLE,
        AccentPreset::CORAL,
    ];

    /// Preset by id; unknown → green (`preset(id:)`).
    pub fn preset(id: &str) -> AccentPreset {
        AccentPreset::ALL
            .into_iter()
            .find(|p| p.id == id)
            .unwrap_or(AccentPreset::GREEN)
    }
}

/// `ThemeManager` state. The app keeps one on the main thread, loads it from settings at launch and
/// saves through `Settings::set_theme_mode` / `set_theme_accent` on change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeState {
    pub mode: AppTheme,
    pub accent: AccentPreset,
}

impl Default for ThemeState {
    fn default() -> Self {
        ThemeState {
            mode: AppTheme::Auto,
            accent: AccentPreset::GREEN,
        }
    }
}

impl ThemeState {
    /// Persisted state (`ThemeManager.init`): stored mode or auto; stored accent (unknown → green) or green.
    pub fn load() -> ThemeState {
        let s = crate::settings::Settings;
        ThemeState {
            mode: s.theme_mode(),
            accent: s.theme_accent(),
        }
    }

    /// Dark palette? `isDarkResolved(system:)`.
    pub fn is_dark_resolved(&self, system_dark: bool) -> bool {
        match self.mode {
            AppTheme::Dark => true,
            AppTheme::Light => false,
            AppTheme::Auto => system_dark,
        }
    }

    /// Forced appearance (`preferredColorScheme`): `Some(true)` dark, `Some(false)` light, `None` = system.
    pub fn preferred_dark(&self) -> Option<bool> {
        match self.mode {
            AppTheme::Dark => Some(true),
            AppTheme::Light => Some(false),
            AppTheme::Auto => None,
        }
    }

    /// dark → light → auto → dark (menu «Сменить тему»). Returns the new mode.
    pub fn cycle(&mut self) -> AppTheme {
        const ORDER: [AppTheme; 3] = [AppTheme::Dark, AppTheme::Light, AppTheme::Auto];
        let i = ORDER.iter().position(|m| *m == self.mode).unwrap_or(0);
        self.mode = ORDER[(i + 1) % ORDER.len()];
        self.mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // AccentPresetTests.swift
    #[test]
    fn test_preset_by_id_resolves() {
        assert_eq!(AccentPreset::preset("blue"), AccentPreset::BLUE);
        assert_eq!(AccentPreset::preset("coral"), AccentPreset::CORAL);
    }

    #[test]
    fn test_preset_unknown_falls_back_to_green() {
        assert_eq!(AccentPreset::preset("несуществует"), AccentPreset::GREEN);
        assert_eq!(AccentPreset::preset(""), AccentPreset::GREEN);
    }

    #[test]
    fn test_all_presets_distinct_with_hexes() {
        let ids: std::collections::HashSet<_> = AccentPreset::ALL.iter().map(|p| p.id).collect();
        assert_eq!(AccentPreset::ALL.len(), 5);
        assert_eq!(ids.len(), 5);
        for p in AccentPreset::ALL {
            assert!(p.dark_hex.starts_with('#') && p.light_hex.starts_with('#'));
        }
    }

    #[test]
    fn resolve_and_cycle() {
        let mut s = ThemeState::default();
        assert!(s.is_dark_resolved(true) && !s.is_dark_resolved(false));
        assert_eq!(s.preferred_dark(), None);
        assert_eq!(s.cycle(), AppTheme::Dark);
        assert!(s.is_dark_resolved(false));
        assert_eq!(s.cycle(), AppTheme::Light);
        assert_eq!(s.preferred_dark(), Some(false));
        assert_eq!(s.cycle(), AppTheme::Auto);
        for m in AppTheme::ALL {
            assert_eq!(AppTheme::from_raw(m.raw()), Some(m));
        }
    }
}
