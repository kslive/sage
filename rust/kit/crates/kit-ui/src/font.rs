//! Fonts: `Font.custom(name, fixedSize:)`, `Font.system(size:weight:)`, registration of the app's
//! own font files (`CTFontManagerRegisterFontsForURL(.process)`), CTFont cache. kit bundles no
//! fonts: each app passes its font dir + file list to [`register_fonts`] at startup.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AllocAnyThread;
use objc2_app_kit::{NSAttributedStringNSStringDrawing, NSFont, NSFontAttributeName};
use objc2_core_foundation::{CFRetained, CFString, CFURL};
use objc2_core_text::{kCTFontWeightTrait, CTFont, CTFontManagerRegisterFontsForURL, CTFontManagerScope, CTFontSymbolicTraits};
use objc2_foundation::{NSAttributedString, NSDictionary, NSNumber, NSString, NSURL};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontWeight {
    UltraLight,
    Thin,
    Light,
    Regular,
    Medium,
    Semibold,
    Bold,
    Heavy,
    Black,
}

impl FontWeight {
    /// `NSFont.Weight` raw values.
    pub fn ns_value(self) -> f64 {
        match self {
            FontWeight::UltraLight => -0.8,
            FontWeight::Thin => -0.6,
            FontWeight::Light => -0.4,
            FontWeight::Regular => 0.0,
            FontWeight::Medium => 0.23,
            FontWeight::Semibold => 0.3,
            FontWeight::Bold => 0.4,
            FontWeight::Heavy => 0.56,
            FontWeight::Black => 0.62,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontFamily {
    /// PostScript name (`Font.custom(_, fixedSize:)`, no Dynamic Type).
    Custom(Rc<str>),
    System,
    SystemMono,
}

/// SwiftUI `Font`.
#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: FontFamily,
    pub size: f64,
    pub weight: Option<FontWeight>,
    pub bold: bool,
    pub italic: bool,
    /// `Font.monospacedDigit()` — tabular figures (`kNumberSpacingType` / `kMonospacedNumbersSelector`).
    pub monospaced_digit: bool,
}

impl Eq for Font {}

impl Hash for Font {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.family.hash(h);
        self.size.to_bits().hash(h);
        self.weight.hash(h);
        self.bold.hash(h);
        self.italic.hash(h);
        self.monospaced_digit.hash(h);
    }
}

impl Font {
    pub fn custom(postscript_name: &str, size: f64) -> Font {
        Font { family: FontFamily::Custom(Rc::from(postscript_name)), size, weight: None, bold: false, italic: false, monospaced_digit: false }
    }
    pub fn system(size: f64, weight: FontWeight) -> Font {
        Font { family: FontFamily::System, size, weight: Some(weight), bold: false, italic: false, monospaced_digit: false }
    }
    pub fn system_mono(size: f64, weight: FontWeight) -> Font {
        Font { family: FontFamily::SystemMono, size, weight: Some(weight), bold: false, italic: false, monospaced_digit: false }
    }
    /// SwiftUI `.body` on macOS = system 13 regular.
    pub fn body() -> Font {
        Font::system(13.0, FontWeight::Regular)
    }
    pub fn weight(mut self, w: FontWeight) -> Font {
        self.weight = Some(w);
        self
    }
    pub fn bold(mut self) -> Font {
        self.bold = true;
        self
    }
    pub fn italic(mut self) -> Font {
        self.italic = true;
        self
    }
    /// SwiftUI `Font.monospacedDigit()`: same face with fixed-width digits (Core Text feature
    /// selector, as `NSFont.monospacedDigitSystemFont` does for SF).
    pub fn monospaced_digit(mut self) -> Font {
        self.monospaced_digit = true;
        self
    }
    /// `NSFont.userFixedPitchFont(ofSize:)` (Menlo unless the user changed it): SwiftUI's
    /// `.monospaced()` fallback for families without a monospaced face (probe: Geist → Menlo).
    pub fn user_fixed_pitch(size: f64) -> Font {
        let name = NSFont::userFixedPitchFontOfSize(size).map(|f| f.fontName().to_string());
        Font::custom(name.as_deref().unwrap_or("Menlo-Regular"), size)
    }

    /// Core Text font for this description (cached per thread).
    pub fn ct_font(&self) -> CFRetained<CTFont> {
        thread_local! {
            static CACHE: RefCell<rustc_hash::FxHashMap<Font, CFRetained<CTFont>>> = RefCell::new(rustc_hash::FxHashMap::default());
        }
        if let Some(f) = CACHE.with(|c| c.borrow().get(self).cloned()) {
            return f;
        }
        let f = self.make_ct_font();
        let f = if self.monospaced_digit { with_monospaced_digits(&f, self.size) } else { f };
        CACHE.with(|c| c.borrow_mut().insert(self.clone(), f.clone()));
        f
    }

    /// The same font as `NSFont` (toll-free bridged).
    pub fn ns_font(&self) -> Retained<NSFont> {
        let ct = self.ct_font();
        // SAFETY: CTFont and NSFont are toll-free bridged.
        unsafe { Retained::retain(CFRetained::as_ptr(&ct).as_ptr() as *mut NSFont).expect("font") }
    }

    fn make_ct_font(&self) -> CFRetained<CTFont> {
        let base: CFRetained<CTFont> = match &self.family {
            FontFamily::Custom(name) => {
                let cf = objc2_core_foundation::CFString::from_str(name);
                // SAFETY: valid CFString, null matrix.
                unsafe { CTFont::with_name(&cf, self.size, std::ptr::null()) }
            }
            FontFamily::System | FontFamily::SystemMono => {
                let w = self.weight.unwrap_or(FontWeight::Regular).ns_value();
                let nf = if self.family == FontFamily::System {
                    NSFont::systemFontOfSize_weight(self.size, w)
                } else {
                    NSFont::monospacedSystemFontOfSize_weight(self.size, w)
                };
                // SAFETY: NSFont is toll-free bridged to CTFont.
                unsafe { CFRetained::retain(std::ptr::NonNull::new(Retained::into_raw(nf) as *mut CTFont).unwrap()) }
            }
        };
        let mut traits = CTFontSymbolicTraits::empty();
        let custom_bold = matches!(self.family, FontFamily::Custom(_)) && (self.bold || matches!(self.weight, Some(FontWeight::Bold | FontWeight::Heavy | FontWeight::Black)));
        let system_bold = !matches!(self.family, FontFamily::Custom(_)) && self.bold;
        if custom_bold || system_bold {
            traits |= CTFontSymbolicTraits::TraitBold;
        }
        if self.italic {
            traits |= CTFontSymbolicTraits::TraitItalic;
        }
        if traits.is_empty() {
            return base;
        }
        // SAFETY: plain CT call; returns None when the family has no such face.
        let with = unsafe { base.copy_with_symbolic_traits(0.0, std::ptr::null(), traits, traits) };
        match with {
            Some(f) => f,
            None if self.italic && traits.contains(CTFontSymbolicTraits::TraitBold) => {
                let b = CTFontSymbolicTraits::TraitBold;
                unsafe { base.copy_with_symbolic_traits(0.0, std::ptr::null(), b, b) }.unwrap_or(base)
            }
            None => base,
        }
    }

    /// True when `.italic()` was requested but the family has no italic face (Geist):
    /// the renderer then applies a synthetic oblique (see PORTING_NOTES §Text).
    pub fn needs_synthetic_italic(&self) -> bool {
        if !self.italic {
            return false;
        }
        let f = self.ct_font();
        // SAFETY: plain getter.
        !unsafe { f.symbolic_traits() }.contains(CTFontSymbolicTraits::TraitItalic)
    }

    /// `kCTFontWeightTrait` of the resolved face (Regular 0, Medium 0.23, Bold 0.4, Light -0.4).
    pub fn weight_trait(&self) -> f64 {
        let f = self.ct_font();
        // SAFETY: CTFontCopyTraits returns a dictionary whose weight value is a CFNumber
        // (toll-free bridged to NSNumber).
        unsafe {
            let traits = f.traits();
            let v = traits.value(kCTFontWeightTrait as *const CFString as *const std::ffi::c_void);
            if v.is_null() {
                0.0
            } else {
                (*(v as *const NSNumber)).doubleValue()
            }
        }
    }

    pub fn metrics(&self) -> FontMetrics {
        let f = self.ct_font();
        // SAFETY: plain getters.
        unsafe { FontMetrics { ascent: f.ascent(), descent: f.descent(), leading: f.leading(), cap_height: f.cap_height(), x_height: f.x_height() } }
    }

    /// One-line height SwiftUI uses for system fonts (SF, SF Mono, any weight):
    /// `ceil(NSAttributedString.size().height)` (probe, macOS 26, 9–40 pt every 0.5: 10.5 → 13,
    /// 26 → 30, 40 → 47 where `round(ascent) + round(descent)` gives 12 / 29 / 47). Custom fonts →
    /// `None` (they use the rounded ascent + descent; for Geist both rules agree). Cached per thread.
    pub fn system_line_height(&self) -> Option<f64> {
        if matches!(self.family, FontFamily::Custom(_)) {
            return None;
        }
        thread_local! {
            static CACHE: RefCell<rustc_hash::FxHashMap<Font, f64>> = RefCell::new(rustc_hash::FxHashMap::default());
        }
        if let Some(h) = CACHE.with(|c| c.borrow().get(self).copied()) {
            return Some(h);
        }
        let ns = self.ns_font();
        // SAFETY: AppKit attribute-name constant; valid string and attribute dictionary.
        let h = unsafe {
            let attrs = NSDictionary::from_slices(&[NSFontAttributeName], &[ns.as_ref() as &AnyObject]);
            let s = NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str("Hg"), Some(&attrs));
            s.size().height.ceil()
        };
        CACHE.with(|c| c.borrow_mut().insert(self.clone(), h));
        Some(h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub leading: f64,
    pub cap_height: f64,
    pub x_height: f64,
}

/// `font` with Core Text feature `kNumberSpacingType` (6) / `kMonospacedNumbersSelector` (0).
fn with_monospaced_digits(font: &CTFont, size: f64) -> CFRetained<CTFont> {
    let ty = objc2_core_foundation::CFNumber::new_i32(6);
    let sel = objc2_core_foundation::CFNumber::new_i32(0);
    // SAFETY: plain Core Text calls on a valid font; null matrix.
    unsafe {
        let desc = font.font_descriptor().copy_with_feature(&ty, &sel);
        CTFont::with_font_descriptor(&desc, size, std::ptr::null())
    }
}

/// `CTFontManagerRegisterFontsForURL(url, .process, &err)` for each `dir/<file>` (`files` are file
/// names with extension, e.g. `"Geist-Regular.ttf"`, `"GeneralSans-Medium.otf"`). Idempotent per
/// path: a file registered once (by any thread) is skipped. Errors are collected; a failed register
/// still counts as success when the face (PostScript name = file stem) already resolves.
pub fn register_fonts(dir: &Path, files: &[&str]) -> Result<(), String> {
    static REGISTERED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let mut done = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    let mut errs = Vec::new();
    for file in files {
        let path = dir.join(file);
        if done.contains(&path) {
            continue;
        }
        if !path.exists() {
            errs.push(format!("missing {}", path.display()));
            continue;
        }
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: NSURL is toll-free bridged to CFURL.
        let cf: &CFURL = unsafe { &*(Retained::as_ptr(&url) as *const CFURL) };
        let ok = unsafe { CTFontManagerRegisterFontsForURL(cf, CTFontManagerScope::Process, std::ptr::null_mut()) };
        let stem = path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
        if ok || NSFont::fontWithName_size(&NSString::from_str(&stem), 12.0).is_some() {
            done.push(path);
        } else {
            errs.push(format!("register failed: {file}"));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("; ")) }
}

/// `Contents/Resources` of the main bundle when the executable runs from an `.app`, else `None`
/// (unbundled dev/test runs: the app supplies its own checkout resources dir).
pub fn bundle_resources_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    let res = contents.join("Resources");
    (contents.file_name().is_some_and(|n| n == "Contents") && res.is_dir()).then_some(res)
}

/// Registers every `.ttf`/`.otf` in `tests/fixtures/fonts` (Geist, OFL) for the crate's unit tests.
#[cfg(test)]
pub(crate) fn register_fixture_fonts() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fonts");
    let files: Vec<String> = std::fs::read_dir(&dir)
        .expect("fixture fonts dir")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ttf") || n.ends_with(".otf"))
        .collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    register_fonts(&dir, &files).expect("fixture fonts");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Width of `s` set in `font` (kit-ui text measurement, pixel-grid rounded).
    fn width(font: &Font, s: &str) -> f64 {
        let env = crate::env::Env::new_snapshot(crate::color::ColorScheme::Dark);
        let t = crate::text::Text::new(s).font(font.clone());
        crate::text::measure(&t, &env, crate::geometry::Proposal::UNSPECIFIED).0.width
    }

    #[test]
    fn monospaced_digit_equalises_digit_widths() {
        let prop = Font::system(20.0, FontWeight::Bold);
        let mono = prop.clone().monospaced_digit();
        assert_ne!(prop, mono);
        assert!((width(&prop, "1111") - width(&prop, "0000")).abs() > 2.0, "SF digits are proportional");
        assert!((width(&mono, "1111") - width(&mono, "0000")).abs() < 0.6, "tabular figures");
    }
}
