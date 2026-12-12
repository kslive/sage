//! Typography: `Foundation/Typography.swift` — General Sans / Cabinet Grotesk with the SF fallback
//! at ×0.93 (rounded), the text-style scale, `Font.sage(size, weight)`, font registration.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use kit_ui::prelude::*;

/// `SageFontFamily` — PostScript names of the bundled Fontshare faces.
pub struct SageFontFamily;

impl SageFontFamily {
    pub const DISPLAY: &'static str = "CabinetGrotesk-Bold";
    pub const DISPLAY_HEAVY: &'static str = "CabinetGrotesk-Extrabold";
    pub const TEXT_REGULAR: &'static str = "GeneralSans-Regular";
    pub const TEXT_MEDIUM: &'static str = "GeneralSans-Medium";
    pub const TEXT_SEMIBOLD: &'static str = "GeneralSans-Semibold";
    pub const TEXT_BOLD: &'static str = "GeneralSans-Bold";

    /// SF is denser/larger than General Sans / Cabinet Grotesk at the same px, so the fallback is
    /// scaled to keep the layout density (`fallbackScale`).
    pub const FALLBACK_SCALE: f64 = 0.93;

    /// `isAvailable(name)` — `NSFont(name:size:) != nil` (cached until the next registration).
    pub fn is_available(name: &str) -> bool {
        AVAILABLE.with(|c| {
            if let Some(v) = c.borrow().get(name) {
                return *v;
            }
            let resolved = Font::custom(name, 12.0).ns_font().fontName().to_string();
            let ok = resolved == name;
            c.borrow_mut().insert(name.to_string(), ok);
            ok
        })
    }

    /// `font(name, size:, systemWeight:)` — the custom face at a fixed size, else system SF at
    /// `round(size × 0.93)` with `system_weight`.
    pub fn font(name: &str, size: f64, system_weight: FontWeight) -> Font {
        if Self::is_available(name) {
            Font::custom(name, size)
        } else {
            Font::system((size * Self::FALLBACK_SCALE).round(), system_weight)
        }
    }
}

thread_local! {
    static AVAILABLE: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
}

/// `SageTextStyle` — the type scale (px → kit-ui).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SageTextStyle {
    DisplayXl,
    H1,
    H2,
    H3,
    Body,
    Ui,
    UiMedium,
    Caption,
    Mono,
}

impl SageTextStyle {
    pub fn font(self) -> Font {
        use SageFontFamily as F;
        match self {
            SageTextStyle::DisplayXl => F::font(F::DISPLAY_HEAVY, 34.0, FontWeight::Heavy),
            SageTextStyle::H1 => F::font(F::DISPLAY, 25.0, FontWeight::Bold),
            SageTextStyle::H2 => F::font(F::DISPLAY, 21.0, FontWeight::Bold),
            SageTextStyle::H3 => F::font(F::TEXT_SEMIBOLD, 17.0, FontWeight::Semibold),
            SageTextStyle::Body => F::font(F::TEXT_REGULAR, 15.0, FontWeight::Regular),
            SageTextStyle::Ui => F::font(F::TEXT_REGULAR, 13.5, FontWeight::Regular),
            SageTextStyle::UiMedium => F::font(F::TEXT_MEDIUM, 13.5, FontWeight::Medium),
            SageTextStyle::Caption => F::font(F::TEXT_SEMIBOLD, 11.0, FontWeight::Semibold),
            SageTextStyle::Mono => Font::system_mono(13.0, FontWeight::Regular),
        }
    }

    pub fn tracking(self) -> f64 {
        match self {
            SageTextStyle::DisplayXl => -0.85,
            SageTextStyle::H1 => -0.5,
            SageTextStyle::H2 => -0.32,
            SageTextStyle::Caption => 0.44,
            _ => 0.0,
        }
    }

    /// `lineSpacing` (declared in Swift; applied only where a view adds `.lineSpacing`).
    pub fn line_spacing(self) -> f64 {
        match self {
            SageTextStyle::Body | SageTextStyle::Ui => 4.0,
            _ => 0.0,
        }
    }
}

/// `Font.sage(size, weight)` — General Sans face for the weight (SF fallback ×0.93).
pub fn sage_font(size: f64, weight: FontWeight) -> Font {
    let name = match weight {
        FontWeight::Medium => SageFontFamily::TEXT_MEDIUM,
        FontWeight::Semibold => SageFontFamily::TEXT_SEMIBOLD,
        FontWeight::Bold | FontWeight::Heavy | FontWeight::Black => SageFontFamily::TEXT_BOLD,
        _ => SageFontFamily::TEXT_REGULAR,
    };
    SageFontFamily::font(name, size, weight)
}

/// `.sageType(style)` — font + tracking of a text style.
pub trait SageTypeExt: IntoView + Sized {
    fn sage_type(self, style: SageTextStyle) -> View {
        self.font(style.font()).tracking(style.tracking())
    }
}

impl<T: IntoView> SageTypeExt for T {}

/// `SageFonts.registerIfNeeded()` — registers the 6 bundled faces process-wide.
pub struct SageFonts;

impl SageFonts {
    /// The bundled OTF files (`DesignSystem/Resources/Fonts`).
    pub const FILES: [&'static str; 6] = [
        "GeneralSans-Regular.otf",
        "GeneralSans-Medium.otf",
        "GeneralSans-Semibold.otf",
        "GeneralSans-Bold.otf",
        "CabinetGrotesk-Bold.otf",
        "CabinetGrotesk-Extrabold.otf",
    ];

    /// `Contents/Resources/fonts` in the app bundle, else the checkout's `rust/resources/fonts`.
    pub fn dir() -> PathBuf {
        kit_ui::font::bundle_resources_dir()
            .map(|r| r.join("fonts"))
            .filter(|d| d.is_dir())
            .unwrap_or_else(Self::checkout_dir)
    }

    /// `rust/resources/fonts` of this checkout (dev runs, tests, visual diff).
    pub fn checkout_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/fonts")
    }

    /// Registers the faces from [`SageFonts::dir`] (idempotent). Swift ignores failures and falls back
    /// to SF; the error is returned for diagnostics.
    pub fn register() -> Result<(), String> {
        Self::register_from(&Self::dir())
    }

    pub fn register_from(dir: &Path) -> Result<(), String> {
        let r = kit_ui::font::register_fonts(dir, &Self::FILES);
        AVAILABLE.with(|c| c.borrow_mut().clear());
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_faces_resolve_after_registration() {
        SageFonts::register().expect("fonts");
        for f in SageFonts::FILES {
            let name = f.trim_end_matches(".otf");
            assert!(SageFontFamily::is_available(name), "{name}");
        }
        assert_eq!(SageTextStyle::H1.font(), Font::custom("CabinetGrotesk-Bold", 25.0));
        assert_eq!(sage_font(12.5, FontWeight::Semibold), Font::custom("GeneralSans-Semibold", 12.5));
        assert_eq!(sage_font(12.0, FontWeight::Heavy), Font::custom("GeneralSans-Bold", 12.0));
    }

    #[test]
    fn missing_face_falls_back_to_sf_at_093_rounded() {
        assert!(!SageFontFamily::is_available("NoSuchFace-Regular"));
        assert_eq!(
            SageFontFamily::font("NoSuchFace-Regular", 13.5, FontWeight::Medium),
            Font::system(13.0, FontWeight::Medium)
        );
        assert_eq!(SageFontFamily::font("NoSuchFace-Regular", 34.0, FontWeight::Heavy), Font::system(32.0, FontWeight::Heavy));
    }

    #[test]
    fn scale_tracking_and_line_spacing() {
        assert_eq!(SageTextStyle::DisplayXl.tracking(), -0.85);
        assert_eq!(SageTextStyle::Caption.tracking(), 0.44);
        assert_eq!(SageTextStyle::Body.line_spacing(), 4.0);
        assert_eq!(SageTextStyle::Mono.font(), Font::system_mono(13.0, FontWeight::Regular));
    }
}
