//! Sage's speech catalog over `kit_asr::TranscriptionCatalog` (specs/04 §7.1, §7.2, §7.7): the two
//! models, the persisted selection (`sage.speech.model`, `off` persists — fix of 1.1.0 bug 2) and the
//! TinyASR recognition language (`sage.speech.language`, read at session start — fix of bug 10).

use kit_asr::{TranscriptionCatalog, TranscriptionEngine};
use sage_core::keys::values;
use sage_core::localization::{AppLanguage, Key};
use sage_core::settings::SettingsOn;

pub use kit_asr::TranscriptionCatalog as KitCatalog;

/// One speech model as Sage shows it (Settings › Speech recognition, onboarding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechModelSpec {
    /// Catalog id, persisted in `sage.speech.model` and used as the model folder name.
    pub id: &'static str,
    /// Product name (not localized).
    pub name: &'static str,
    /// One-line description.
    pub description: Key,
    /// Estimated download size (denominator of the honest progress).
    pub size_bytes: u64,
    pub engine: TranscriptionEngine,
}

/// TinyASR then GigaAM (kit order: ascending size).
pub static CATALOG: [SpeechModelSpec; 2] = [
    SpeechModelSpec {
        id: TranscriptionCatalog::TINY_ASR_ID,
        name: "TinyASR",
        description: Key::SpeechTinyasrDesc,
        size_bytes: 37_000_000,
        engine: TranscriptionEngine::TinyASR,
    },
    SpeechModelSpec {
        id: TranscriptionCatalog::GIGAAM_ID,
        name: "GigaAM v3",
        description: Key::SpeechGigaamDesc,
        size_bytes: 230_000_000,
        engine: TranscriptionEngine::GigaAM,
    },
];

/// Catalog entry of `id`.
pub fn spec(id: &str) -> Option<&'static SpeechModelSpec> {
    CATALOG.iter().find(|m| m.id == id)
}

/// Recommended model for this Mac (TinyASR on Apple Silicon, GigaAM on Intel).
pub fn default_id() -> &'static str {
    TranscriptionCatalog::default_id()
}

/// The model can run on this Mac (TinyASR needs Apple Silicon).
pub fn is_available(id: &str) -> bool {
    spec(id).is_some() && TranscriptionCatalog::is_available(id)
}

/// The persisted voice-input choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// «No voice input» (`sage.speech.model = off`).
    Off,
    /// A catalog model (it may still be missing on disk or unavailable on this Mac).
    Model(&'static str),
}

impl Selection {
    /// Resolution of the raw key: absent → [`default_id`]; `off` → Off; a catalog id → that model;
    /// anything else (a Whisper id left by an interrupted 1.x migration, a typo) → Off (mic hidden).
    pub fn from_stored(raw: Option<&str>) -> Selection {
        match raw {
            None => Selection::Model(default_id()),
            Some(values::SPEECH_MODEL_OFF) => Selection::Off,
            Some(id) => spec(id).map_or(Selection::Off, |s| Selection::Model(s.id)),
        }
    }

    pub fn read(settings: &SettingsOn<'_>) -> Selection {
        Selection::from_stored(settings.speech_model().as_deref())
    }

    /// Value written to `sage.speech.model`.
    pub fn raw(self) -> &'static str {
        match self {
            Selection::Off => values::SPEECH_MODEL_OFF,
            Selection::Model(id) => id,
        }
    }

    pub fn model(self) -> Option<&'static str> {
        match self {
            Selection::Off => None,
            Selection::Model(id) => Some(id),
        }
    }
}

/// TinyASR recognition language (`sage.speech.language`; GigaAM is Russian-only and ignores it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeechLanguage {
    /// Follow the UI language (default; 1.1.0 behaviour).
    Interface,
    /// Let TinyASR detect the language.
    Auto,
    En,
    Ru,
    Uk,
}

impl SpeechLanguage {
    /// Picker order.
    pub const ALL: [SpeechLanguage; 5] =
        [SpeechLanguage::Interface, SpeechLanguage::Auto, SpeechLanguage::En, SpeechLanguage::Ru, SpeechLanguage::Uk];

    pub fn raw(self) -> &'static str {
        match self {
            SpeechLanguage::Interface => values::SPEECH_LANGUAGE_INTERFACE,
            SpeechLanguage::Auto => "auto",
            SpeechLanguage::En => "en",
            SpeechLanguage::Ru => "ru",
            SpeechLanguage::Uk => "uk",
        }
    }

    /// Stored value → language; unknown values read as `Interface`.
    pub fn from_raw(raw: &str) -> SpeechLanguage {
        SpeechLanguage::ALL.into_iter().find(|l| l.raw() == raw).unwrap_or(SpeechLanguage::Interface)
    }

    pub fn read(settings: &SettingsOn<'_>) -> SpeechLanguage {
        SpeechLanguage::from_raw(&settings.speech_language())
    }

    /// Picker label.
    pub fn label(self) -> Key {
        match self {
            SpeechLanguage::Interface => Key::SpeechLangInterface,
            SpeechLanguage::Auto => Key::SpeechLangAuto,
            SpeechLanguage::En => Key::SpeechLangEn,
            SpeechLanguage::Ru => Key::SpeechLangRu,
            SpeechLanguage::Uk => Key::SpeechLangUk,
        }
    }

    /// TinyASR `--language` code for a session started while the UI shows `ui` (`None` = auto).
    pub fn code(self, ui: AppLanguage) -> Option<&'static str> {
        match self {
            SpeechLanguage::Interface => Some(ui.raw()),
            SpeechLanguage::Auto => None,
            SpeechLanguage::En => Some("en"),
            SpeechLanguage::Ru => Some("ru"),
            SpeechLanguage::Uk => Some("uk"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit_platform::hw::with_apple_silicon;

    #[test]
    fn catalog_matches_kit() {
        assert_eq!(CATALOG.len(), KitCatalog::ALL.len());
        for (sage, kit) in CATALOG.iter().zip(KitCatalog::ALL) {
            assert_eq!(sage.id, kit.id);
            assert_eq!(sage.engine, kit.engine);
            assert_eq!(sage.size_bytes, kit.size_bytes());
        }
    }

    #[test]
    fn selection_resolution() {
        with_apple_silicon(true, || {
            assert_eq!(Selection::from_stored(None), Selection::Model(KitCatalog::TINY_ASR_ID));
        });
        with_apple_silicon(false, || {
            assert_eq!(Selection::from_stored(None), Selection::Model(KitCatalog::GIGAAM_ID));
            // A stored TinyASR on Intel stays selected (status error, mic hidden), as Ember.
            assert_eq!(Selection::from_stored(Some(KitCatalog::TINY_ASR_ID)), Selection::Model(KitCatalog::TINY_ASR_ID));
            assert!(!is_available(KitCatalog::TINY_ASR_ID));
        });
        assert_eq!(Selection::from_stored(Some("off")), Selection::Off);
        assert_eq!(Selection::from_stored(Some("base")), Selection::Off);
        assert_eq!(Selection::from_stored(Some(KitCatalog::GIGAAM_ID)).raw(), KitCatalog::GIGAAM_ID);
        assert_eq!(Selection::Off.raw(), "off");
        assert!(!is_available("base"));
    }

    #[test]
    fn language_codes() {
        assert_eq!(SpeechLanguage::from_raw("interface").code(AppLanguage::Ru), Some("ru"));
        assert_eq!(SpeechLanguage::Interface.code(AppLanguage::En), Some("en"));
        assert_eq!(SpeechLanguage::from_raw("auto").code(AppLanguage::Ru), None);
        assert_eq!(SpeechLanguage::from_raw("uk").code(AppLanguage::En), Some("uk"));
        assert_eq!(SpeechLanguage::from_raw("zh"), SpeechLanguage::Interface);
        for l in SpeechLanguage::ALL {
            assert_eq!(SpeechLanguage::from_raw(l.raw()), l);
        }
    }
}
