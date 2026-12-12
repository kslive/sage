//! `Text`: spans, environment resolution, Core Text line breaking/truncation/measurement and
//! drawing. Mirrors SwiftUI `Text` sizing: tight width, word wrap with cluster fallback, honours
//! the height proposal by truncating the last visible line, `lineLimit`, `lineSpacing`,
//! `tracking`/`kerning`, `multilineTextAlignment`, `truncationMode`, `textCase`.

use std::cell::{Cell, OnceCell, RefCell};
use std::hash::{Hash, Hasher};
use std::ops::Add;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_foundation::{CFAttributedString, CFRange, CFRetained, CFString, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGGlyph, CGLineCap, CGLineJoin};
use objc2_core_text::{
    kCTBaselineOffsetAttributeName, kCTFontAttributeName, kCTForegroundColorAttributeName, kCTKernAttributeName,
    kCTRunDelegateAttributeName, kCTTrackingAttributeName, CTFont, CTFontOrientation, CTFontSymbolicTraits, CTLine, CTRun,
    CTRunDelegate, CTRunDelegateCallbacks, CTTypesetter, kCTRunDelegateCurrentVersion, CTLineTruncationType,
};
use objc2_foundation::{NSMutableAttributedString, NSNumber, NSRange, NSString};

use crate::color::{Color, ColorScheme, LinearGradient, Paint};
use crate::env::Env;
use crate::font::{Font, FontWeight};
use crate::geometry::{Point, Proposal, Rect, Size};
use crate::metrics;
use crate::shape::{PathData, PathEl};

mod prepared;
pub use prepared::PreparedLine;

/// SwiftUI `TextAlignment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlignment {
    #[default]
    Leading,
    Center,
    Trailing,
}

/// SwiftUI `Text.TruncationMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TruncationMode {
    Head,
    #[default]
    Tail,
    Middle,
}

/// SwiftUI `Text.Case`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextCase {
    Uppercase,
    Lowercase,
}

/// One run of a `Text` (SwiftUI `Text` concatenation / `AttributedString` run).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TextSpan {
    pub text: String,
    pub font: Option<Font>,
    pub color: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub tracking: Option<f64>,
    pub kerning: Option<f64>,
    pub underline: bool,
    pub strikethrough: bool,
    pub baseline_offset: f64,
    /// Markdown inline code (`InlinePresentationIntent.code`).
    pub code: bool,
    /// Markdown link destination.
    pub link: Option<String>,
    /// Gradient fill of the glyphs (`Text::foreground_gradient`); wins over `color` when drawing.
    pub gradient: Option<LinearGradient>,
    /// Inline image (`Text::attachment`): the span's text is one U+FFFC whose box the image takes.
    pub attachment: Option<Rc<TextAttachment>>,
}

/// Inline image of a `Text` run — SwiftUI `Text(Image(…))` / `NSTextAttachment`. The span holds one
/// U+FFFC whose glyph box is reserved with a `CTRunDelegate`; [`TextLayout::draw`] draws the image in
/// the span's resolved colour (the link colour for link spans), so it follows `.foreground`, link
/// colours and dynamic colours on a scheme switch like the glyphs around it. Copy and accessibility
/// skip it.
#[derive(Clone, Debug, PartialEq)]
pub struct TextAttachment {
    pub image: AttachmentImage,
    /// Image box relative to the pen position on the baseline, y-up like `NSTextAttachment.bounds`:
    /// `origin.y = -1` puts the bottom edge 1 pt below the baseline (CSS `vertical-align: -1px`).
    pub bounds: Rect,
    /// Horizontal advance of the run (≥ `bounds.max_x()`; the rest is space after the image).
    pub advance: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AttachmentImage {
    /// SF Symbol (`Image(systemName:)` with `Font::system(point_size, weight)`).
    Symbol { name: Rc<str>, point_size: f64, weight: FontWeight },
    /// Vector path in the image box (origin top-left, y-down, `bounds.size`): stroked with round
    /// caps/joins at `stroke` width, or filled when `stroke` is `None`.
    Path { path: Rc<PathData>, stroke: Option<f64> },
}

impl TextAttachment {
    /// A path icon of `size` sitting on the baseline.
    pub fn path(path: PathData, size: Size, stroke: Option<f64>) -> TextAttachment {
        TextAttachment { image: AttachmentImage::Path { path: Rc::new(path), stroke }, bounds: Rect::new(0.0, 0.0, size.width, size.height), advance: size.width }
    }
    /// An SF Symbol with `Image(systemName:)` metrics: content box, baseline at the symbol's own
    /// baseline (like a symbol inside SwiftUI `Text`).
    pub fn symbol(name: &str, point_size: f64, weight: FontWeight) -> TextAttachment {
        let (size, baseline_from_top) = crate::native::symbol_metrics(name, &Font::system(point_size, weight));
        TextAttachment {
            image: AttachmentImage::Symbol { name: Rc::from(name), point_size, weight },
            bounds: Rect::new(0.0, baseline_from_top - size.height, size.width, size.height),
            advance: size.width,
        }
    }
    /// Moves the image box up (`dy > 0`) or down from where it sits.
    pub fn baseline_offset(mut self, dy: f64) -> TextAttachment {
        self.bounds.origin.y += dy;
        self
    }
    /// Space after the image (CSS `margin-right`).
    pub fn spacing_after(mut self, s: f64) -> TextAttachment {
        self.advance = self.bounds.max_x() + s;
        self
    }
    fn ascent(&self) -> f64 {
        self.bounds.max_y().max(0.0)
    }
    fn descent(&self) -> f64 {
        (-self.bounds.min_y()).max(0.0)
    }
}

impl Hash for TextAttachment {
    fn hash<H: Hasher>(&self, h: &mut H) {
        [self.bounds.origin.x, self.bounds.origin.y, self.bounds.size.width, self.bounds.size.height, self.advance].map(f64::to_bits).hash(h);
        match &self.image {
            AttachmentImage::Symbol { name, point_size, weight } => {
                0u8.hash(h);
                name.hash(h);
                point_size.to_bits().hash(h);
                weight.hash(h);
            }
            AttachmentImage::Path { path, stroke } => {
                1u8.hash(h);
                stroke.map(f64::to_bits).hash(h);
                hash_path(path, h);
            }
        }
    }
}

fn hash_path<H: Hasher>(p: &PathData, h: &mut H) {
    fn put<H: Hasher, const N: usize>(h: &mut H, tag: u8, nums: [f64; N]) {
        h.write_u8(tag);
        for n in nums {
            h.write_u64(n.to_bits());
        }
    }
    h.write_usize(p.els.len());
    for e in &p.els {
        match e {
            PathEl::MoveTo(a) => put(h, 0, [a.x, a.y]),
            PathEl::LineTo(a) => put(h, 1, [a.x, a.y]),
            PathEl::QuadTo(a, c) => put(h, 2, [a.x, a.y, c.x, c.y]),
            PathEl::CubicTo(a, b, c) => put(h, 3, [a.x, a.y, b.x, b.y, c.x, c.y]),
            PathEl::Close => put(h, 4, []),
            PathEl::Arc { center, radius, start, end, clockwise } => put(h, if *clockwise { 5 } else { 6 }, [center.x, center.y, *radius, *start, *end]),
            PathEl::Rect(r) => put(h, 7, [r.origin.x, r.origin.y, r.size.width, r.size.height]),
            PathEl::RoundedRect { rect: r, rx, ry, style } => put(h, 8 + *style as u8, [r.origin.x, r.origin.y, r.size.width, r.size.height, *rx, *ry]),
            PathEl::Ellipse(r) => put(h, 10, [r.origin.x, r.origin.y, r.size.width, r.size.height]),
        }
    }
}

impl Hash for TextSpan {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.text.hash(h);
        self.font.hash(h);
        self.color.hash(h);
        self.bold.hash(h);
        self.italic.hash(h);
        self.tracking.map(f64::to_bits).hash(h);
        self.kerning.map(f64::to_bits).hash(h);
        self.underline.hash(h);
        self.strikethrough.hash(h);
        self.baseline_offset.to_bits().hash(h);
        self.code.hash(h);
        self.link.hash(h);
        if let Some(g) = &self.gradient {
            g.gradient.hash(h);
            [g.start.x, g.start.y, g.end.x, g.end.y].map(f64::to_bits).hash(h);
        }
        self.attachment.hash(h);
    }
}

/// SwiftUI `Text` value (builder). Text-local modifiers apply to every span so concatenation
/// (`a + b`) keeps per-span styling, like SwiftUI's `Text` modifiers returning `Text`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Text {
    pub spans: Vec<TextSpan>,
}

impl Text {
    pub fn new(s: impl Into<String>) -> Text {
        Text { spans: vec![TextSpan { text: s.into(), ..Default::default() }] }
    }
    /// `Text(verbatim:)` — identical here (no localisation lookup in kit-ui).
    pub fn verbatim(s: impl Into<String>) -> Text {
        Text::new(s)
    }
    pub fn spans(spans: Vec<TextSpan>) -> Text {
        Text { spans }
    }
    /// `Text(Image(…))`: one inline image (concatenate with `+`).
    pub fn attachment(a: TextAttachment) -> Text {
        Text { spans: vec![TextSpan::attachment(a)] }
    }
}

impl TextSpan {
    /// A span holding the inline image `a` (text = U+FFFC).
    pub fn attachment(a: TextAttachment) -> TextSpan {
        TextSpan { text: OBJECT_REPLACEMENT.to_string(), attachment: Some(Rc::new(a)), ..Default::default() }
    }
}

/// U+FFFC, the character an attachment occupies in the laid-out string.
pub const OBJECT_REPLACEMENT: char = '\u{FFFC}';

impl Text {
    /// `Text(AttributedString(markdown: s, options: .init(interpretedSyntax:
    /// .inlineOnlyPreservingWhitespace)))`, falling back to the plain string on parse failure.
    pub fn markdown_inline(s: &str) -> Text {
        Text { spans: crate::markdown::parse_inline(s) }
    }
    /// Inline Markdown for a growing paragraph. An open strong span can
    /// already be bold. Always use `markdown_inline` for the final text.
    pub fn markdown_streaming(s: &str) -> Text {
        Text { spans: crate::markdown::parse_streaming_inline(s) }
    }
    fn map(mut self, f: impl Fn(&mut TextSpan)) -> Text {
        self.spans.iter_mut().for_each(f);
        self
    }
    pub fn font(self, f: Font) -> Text {
        self.map(|s| {
            if s.font.is_none() {
                s.font = Some(f.clone())
            }
        })
    }
    pub fn foreground(self, c: Color) -> Text {
        self.map(|s| {
            if s.color.is_none() {
                s.color = Some(c)
            }
        })
    }
    /// Fills the glyphs with `g` (CSS `background-clip: text` with the default
    /// `box-decoration-break: slice`): the gradient box of each span's run of text is as wide as
    /// all its line fragments laid end to end and one line tall, its unit points are relative to
    /// that box, and every fragment shows its own slice — a gradient over a phrase that wraps keeps
    /// flowing on the next line. Static: drawn once with the text (no extra layers, no per-frame
    /// work). Spans that already have a gradient keep it; selection, links and decorations still use
    /// the span colour.
    pub fn foreground_gradient(self, g: LinearGradient) -> Text {
        self.map(|s| {
            if s.gradient.is_none() {
                s.gradient = Some(g.clone())
            }
        })
    }
    pub fn tracking(self, t: f64) -> Text {
        self.map(|s| {
            if s.tracking.is_none() {
                s.tracking = Some(t)
            }
        })
    }
    pub fn kerning(self, k: f64) -> Text {
        self.map(|s| {
            if s.kerning.is_none() {
                s.kerning = Some(k)
            }
        })
    }
    pub fn bold(self) -> Text {
        self.map(|s| s.bold = true)
    }
    pub fn italic(self) -> Text {
        self.map(|s| s.italic = true)
    }
    pub fn underline(self) -> Text {
        self.map(|s| s.underline = true)
    }
    pub fn strikethrough(self) -> Text {
        self.map(|s| s.strikethrough = true)
    }
    pub fn baseline_offset(self, o: f64) -> Text {
        self.map(|s| s.baseline_offset = o)
    }
    pub fn plain_string(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

impl Add for Text {
    type Output = Text;
    fn add(mut self, o: Text) -> Text {
        self.spans.extend(o.spans);
        self
    }
}

/// Environment-derived text style (everything that affects layout or drawing).
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub font: Font,
    pub color: Color,
    pub tracking: Option<f64>,
    pub kerning: Option<f64>,
    pub line_spacing: f64,
    pub line_limit: Option<usize>,
    pub alignment: TextAlignment,
    pub truncation: TruncationMode,
    pub text_case: Option<TextCase>,
    pub bold: bool,
    pub italic: bool,
    pub scheme: ColorScheme,
    pub link_color: Color,
}

impl Hash for TextStyle {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.font.hash(h);
        self.color.hash(h);
        self.tracking.map(f64::to_bits).hash(h);
        self.kerning.map(f64::to_bits).hash(h);
        self.line_spacing.to_bits().hash(h);
        self.line_limit.hash(h);
        self.alignment.hash(h);
        self.truncation.hash(h);
        self.text_case.hash(h);
        self.bold.hash(h);
        self.italic.hash(h);
        self.scheme.hash(h);
        self.link_color.hash(h);
    }
}

impl TextStyle {
    pub fn from_env(env: &Env) -> TextStyle {
        let color = match &env.foreground {
            crate::color::Paint::Color(c) => *c,
            _ => Color::PRIMARY,
        };
        TextStyle {
            font: env.font.clone().unwrap_or_else(Font::body),
            color,
            tracking: env.tracking,
            kerning: env.kerning,
            line_spacing: env.line_spacing,
            line_limit: env.line_limit,
            alignment: env.multiline_alignment,
            truncation: env.truncation,
            text_case: env.text_case,
            bold: env.bold,
            italic: env.italic,
            scheme: env.color_scheme,
            link_color: env.link_color,
        }
    }
}

/// A laid-out line: Core Text line + its baseline origin inside the text frame.
pub struct TextLine {
    pub line: CFRetained<CTLine>,
    pub origin: Point,
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub leading: f64,
}

/// Underline / strikethrough segment in text-frame coordinates.
#[derive(Clone, Debug)]
pub struct Decoration {
    pub x0: f64,
    pub x1: f64,
    pub y: f64,
    pub thickness: f64,
    pub color: Color,
}

/// Result of laying out a `Text` for a proposal.
pub struct TextLayout {
    /// Fixed-size, non-selectable labels can be rasterized before being
    /// delivered to the main thread. They retain their full accessibility text.
    pub(crate) bitmap: Option<CFRetained<objc2_io_surface::IOSurfaceRef>>,
    pub size: Size,
    pub lines: Vec<TextLine>,
    pub first_baseline: f64,
    pub last_baseline: f64,
    pub decorations: Vec<Decoration>,
    /// Skew for synthetic italics (Geist has no italic face).
    pub synthetic_italic: bool,
    pub scheme: ColorScheme,
    pub string: String,
    /// Hash of the spans and style (not the proposal): equal for re-layouts of the same text at
    /// another width, so the renderer cross-fades only real content changes.
    pub content: u64,
    /// Markdown links (`TextSpan::link`), adjacent spans with one destination merged.
    pub links: Vec<TextLink>,
    /// The proposal cut the text: lines dropped (height / `line_limit`) or a line shortened to
    /// the width, an ellipsis inserted. `string` stays the full text.
    pub truncated: bool,
    /// Gradient fills of span runs (`TextSpan::gradient`), indexed by the run attribute.
    pub gradients: Vec<LinearGradient>,
    /// Inline images (`TextSpan::attachment`) with their span colour, indexed by the run attribute.
    pub attachments: Vec<(Rc<TextAttachment>, Color)>,
}

/// A link span of a laid-out `Text`: UTF-16 range of [`TextLayout::string`] + destination.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLink {
    pub range: std::ops::Range<usize>,
    pub href: Rc<str>,
}

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextLayout").field("size", &self.size).field("lines", &self.lines.len()).finish()
    }
}

struct Resolved {
    attr: Retained<NSMutableAttributedString>,
    string: String,
    synthetic_italic: bool,
    decorations: Vec<(usize, usize, bool, Color, Font)>, // utf16 range, underline?, color, font
    base_font: Font,
    links: Vec<TextLink>,
    gradients: Vec<LinearGradient>,
    attachments: Vec<(Rc<TextAttachment>, Color)>,
}

fn apply_case(s: &str, c: Option<TextCase>) -> String {
    match c {
        Some(TextCase::Uppercase) => s.to_uppercase(),
        Some(TextCase::Lowercase) => s.to_lowercase(),
        None => s.to_string(),
    }
}

fn cf_key(k: &CFString) -> &NSString {
    // SAFETY: CFString is toll-free bridged to NSString.
    unsafe { &*(k as *const CFString as *const NSString) }
}

/// Font a span is drawn with: its own font (else the environment's), `.bold()`/`.italic()`, and
/// markdown `code` → `.monospaced()`.
fn span_font(sp: &TextSpan, st: &TextStyle) -> Font {
    let mut font = sp.font.clone().unwrap_or_else(|| st.font.clone());
    if sp.bold || st.bold {
        font = font.bold();
    }
    if sp.italic || st.italic {
        font = font.italic();
    }
    if sp.code {
        font = metrics::code_font(&font);
    }
    font
}

pub(crate) fn single_span_box(sp: &TextSpan, st: &TextStyle) -> (f64, f64) {
    metrics::line_box(&span_font(sp, st))
}

fn resolve(spans: &[TextSpan], st: &TextStyle) -> Resolved {
    let mut string = String::new();
    let mut runs = Vec::new();
    for sp in spans {
        let t = apply_case(&sp.text, st.text_case);
        runs.push((t.encode_utf16().count(), sp));
        string.push_str(&t);
    }
    let ns = NSString::from_str(&string);
    let attr = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &ns);
    let mut loc = 0usize;
    let mut synthetic_italic = false;
    let mut decorations = Vec::new();
    let mut links: Vec<TextLink> = Vec::new();
    let mut gradients: Vec<LinearGradient> = Vec::new();
    let mut attachments: Vec<(Rc<TextAttachment>, Color)> = Vec::new();
    for (len, sp) in runs {
        if len == 0 {
            continue;
        }
        let range = NSRange::new(loc, len);
        let font = span_font(sp, st);
        if font.needs_synthetic_italic() {
            synthetic_italic = true;
        }
        let color = if sp.link.is_some() { st.link_color } else { sp.color.unwrap_or(st.color) };
        let ct = font.ct_font();
        let cg = color.cg(st.scheme);
        // SAFETY: attribute values are valid CF/ObjC objects of the documented types.
        unsafe {
            attr.addAttribute_value_range(cf_key(kCTFontAttributeName), &*(CFRetained::as_ptr(&ct).as_ptr() as *const AnyObject), range);
            attr.addAttribute_value_range(cf_key(kCTForegroundColorAttributeName), &*(CFRetained::as_ptr(&cg).as_ptr() as *const AnyObject), range);
            if let Some(t) = sp.tracking.or(st.tracking) {
                let n = NSNumber::new_f64(t);
                attr.addAttribute_value_range(cf_key(metrics::tracking_key(kCTTrackingAttributeName, kCTKernAttributeName)), &n, range);
            }
            if let Some(k) = sp.kerning.or(st.kerning) {
                let n = NSNumber::new_f64(k);
                attr.addAttribute_value_range(cf_key(kCTKernAttributeName), &n, range);
            }
            if sp.baseline_offset != 0.0 {
                let n = NSNumber::new_f64(sp.baseline_offset);
                attr.addAttribute_value_range(cf_key(kCTBaselineOffsetAttributeName), &n, range);
            }
        }
        if let Some(g) = &sp.gradient {
            // Adjacent spans with the same gradient share one slice box (one phrase).
            if gradients.last() != Some(g) || !last_span_had_gradient(&attr, loc) {
                gradients.push(g.clone());
            }
            let n = NSNumber::new_usize(gradients.len() - 1);
            // SAFETY: NSNumber value under a string key.
            unsafe { attr.addAttribute_value_range(&gradient_key(), &n, range) };
        }
        if sp.underline || sp.link.is_some() && metrics::LINK_UNDERLINE {
            decorations.push((loc, loc + len, true, color, font.clone()));
        }
        if sp.strikethrough {
            decorations.push((loc, loc + len, false, color, font.clone()));
        }
        if let Some(a) = &sp.attachment {
            // The glyph box comes from the run delegate; the U+FFFC glyph itself draws nothing.
            let delegate = run_delegate(a);
            let clear = Color::CLEAR.cg(st.scheme);
            let n = NSNumber::new_usize(attachments.len());
            attachments.push((a.clone(), color));
            // SAFETY: a CTRunDelegate / CGColor / NSNumber under their documented keys.
            unsafe {
                attr.addAttribute_value_range(cf_key(kCTRunDelegateAttributeName), &*(CFRetained::as_ptr(&delegate).as_ptr() as *const AnyObject), range);
                attr.addAttribute_value_range(cf_key(kCTForegroundColorAttributeName), &*(CFRetained::as_ptr(&clear).as_ptr() as *const AnyObject), range);
                attr.addAttribute_value_range(&attachment_key(), &n, range);
            }
        }
        if let Some(href) = &sp.link {
            match links.last_mut() {
                Some(l) if l.range.end == loc && &*l.href == href.as_str() => l.range.end = loc + len,
                _ => links.push(TextLink { range: loc..loc + len, href: Rc::from(href.as_str()) }),
            }
        }
        loc += len;
    }
    Resolved { attr, string, synthetic_italic, decorations, base_font: st.font.clone(), links, gradients, attachments }
}

/// Attribute marking the run of `TextLayout::attachments[n]`.
fn attachment_key() -> Retained<NSString> {
    NSString::from_str("KitTextAttachment")
}

/// `CTRunDelegate` reserving the attachment's box: (ascent, descent, advance) in a boxed refcon
/// freed by the delegate's dealloc callback.
fn run_delegate(a: &TextAttachment) -> CFRetained<CTRunDelegate> {
    unsafe extern "C-unwind" fn dealloc(r: std::ptr::NonNull<std::ffi::c_void>) {
        // SAFETY: the refcon is the `Box<[f64; 3]>` leaked below, released exactly once here.
        drop(unsafe { Box::from_raw(r.as_ptr() as *mut [f64; 3]) });
    }
    unsafe extern "C-unwind" fn ascent(r: std::ptr::NonNull<std::ffi::c_void>) -> f64 {
        // SAFETY: live refcon (the delegate owns it).
        unsafe { (*(r.as_ptr() as *const [f64; 3]))[0] }
    }
    unsafe extern "C-unwind" fn descent(r: std::ptr::NonNull<std::ffi::c_void>) -> f64 {
        // SAFETY: as above.
        unsafe { (*(r.as_ptr() as *const [f64; 3]))[1] }
    }
    unsafe extern "C-unwind" fn width(r: std::ptr::NonNull<std::ffi::c_void>) -> f64 {
        // SAFETY: as above.
        unsafe { (*(r.as_ptr() as *const [f64; 3]))[2] }
    }
    let mut cb = CTRunDelegateCallbacks {
        version: kCTRunDelegateCurrentVersion as _,
        dealloc: Some(dealloc),
        getAscent: Some(ascent),
        getDescent: Some(descent),
        getWidth: Some(width),
    };
    let refcon = Box::into_raw(Box::new([a.ascent(), a.descent(), a.advance]));
    // SAFETY: valid callbacks (copied by Core Text) and refcon.
    unsafe { CTRunDelegate::new(std::ptr::NonNull::from(&mut cb), refcon as *mut std::ffi::c_void) }.expect("CTRunDelegateCreate")
}

/// Attachment index of a glyph run (the `KitTextAttachment` attribute), if any.
fn run_attachment(run: &CTRun) -> Option<usize> {
    let key = attachment_key();
    // SAFETY: CFDictionary lookup with a CFString key; the value (if any) is an NSNumber.
    let v = unsafe { run.attributes().value(Retained::as_ptr(&key) as *const std::ffi::c_void) };
    if v.is_null() {
        return None;
    }
    // SAFETY: we only ever store NSNumber values under this key.
    Some(unsafe { &*(v as *const NSNumber) }.unsignedIntegerValue())
}

/// Attribute marking runs drawn with `TextLayout::gradients[n]`.
fn gradient_key() -> Retained<NSString> {
    NSString::from_str("KitTextGradient")
}

fn last_span_had_gradient(attr: &NSMutableAttributedString, loc: usize) -> bool {
    loc > 0 && unsafe { attr.attribute_atIndex_effectiveRange(&gradient_key(), loc - 1, std::ptr::null_mut()) }.is_some()
}

/// Gradient index of a glyph run (the `KitTextGradient` attribute), if any.
fn run_gradient(run: &CTRun) -> Option<usize> {
    let key = gradient_key();
    // SAFETY: CFDictionary lookup with a CFString key; the value (if any) is an NSNumber.
    let v = unsafe { run.attributes().value(Retained::as_ptr(&key) as *const std::ffi::c_void) };
    if v.is_null() {
        return None;
    }
    // SAFETY: we only ever store NSNumber values under this key.
    let n = unsafe { &*(v as *const NSNumber) };
    Some(n.unsignedIntegerValue())
}

fn as_cf(attr: &NSMutableAttributedString) -> &CFAttributedString {
    // SAFETY: NSAttributedString is toll-free bridged to CFAttributedString.
    unsafe { &*(attr as *const NSMutableAttributedString as *const CFAttributedString) }
}

fn line_bounds(line: &CTLine) -> (f64, f64, f64, f64) {
    let (mut a, mut d, mut l) = (0.0, 0.0, 0.0);
    // SAFETY: out-pointers are valid.
    let w = unsafe { line.typographic_bounds(&mut a, &mut d, &mut l) };
    // SAFETY: plain getter.
    let trailing = unsafe { line.trailing_whitespace_width() };
    (w - trailing, a, d, l)
}

/// A cached layout and the layout pass that last used it.
struct CacheEntry {
    layout: Rc<TextLayout>,
    pass: u64,
}

/// A text's resolved attributed string and its typesetter (shaping), shared by its layouts at
/// every proposal: a stack measures a `Text` at 2–3 widths per pass, and creating the
/// `CTTypesetter` is most of a layout's cost.
struct Shaped {
    r: Resolved,
    /// `None` for an empty string.
    ts: Option<CFRetained<CTTypesetter>>,
    utf16: Vec<u16>,
    /// Single-line labels share one original CTLine across the horizontal
    /// stack's minimum, ideal and final proposals. Truncation is width-specific.
    unbroken: OnceCell<Option<CFRetained<CTLine>>>,
}

struct ShapedEntry {
    shaped: Rc<Shaped>,
    pass: u64,
}

thread_local! {
    static CACHE: RefCell<rustc_hash::FxHashMap<u64, CacheEntry>> = RefCell::new(rustc_hash::FxHashMap::default());
    static SHAPED: RefCell<rustc_hash::FxHashMap<u64, ShapedEntry>> = RefCell::new(rustc_hash::FxHashMap::default());
    /// Completed `LayoutCx::run` passes on this thread (every host).
    static PASS: Cell<u64> = const { Cell::new(0) };
}

/// Layout passes an unused cached layout survives. Every pass lays out all the texts its host
/// shows, so the cache keeps what is on screen (plus recent proposals) instead of every text
/// laid out since launch; another host's layouts survive a few passes of this one.
const CACHE_PASSES: u64 = 8;

/// Lays out `spans` with `style` for `proposal` (cached).
pub fn layout_text(spans: &[TextSpan], style: &TextStyle, proposal: Proposal) -> Rc<TextLayout> {
    // At least one line is always laid out, irrespective of available height.
    let proposal = if style.line_limit == Some(1) { Proposal::new(proposal.width, None) } else { proposal };
    let mut h = rustc_hash::FxHasher::default();
    spans.hash(&mut h);
    style.hash(&mut h);
    let content = h.finish();
    proposal.bits().hash(&mut h);
    let key = h.finish();
    let pass = PASS.with(Cell::get);
    let hit = CACHE.with(|c| {
        c.borrow_mut().get_mut(&key).map(|e| {
            e.pass = pass;
            e.layout.clone()
        })
    });
    if let Some(l) = hit {
        return l;
    }
    let l = Rc::new(compute(spans, style, proposal, content));
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 8192 {
            c.clear();
        }
        c.insert(key, CacheEntry { layout: l.clone(), pass });
    });
    l
}

/// End of a `LayoutCx::run` pass: drops the layouts no pass used in the last `CACHE_PASSES`.
pub(crate) fn end_layout_pass() {
    let pass = PASS.with(|p| {
        p.set(p.get() + 1);
        p.get()
    });
    CACHE.with(|c| c.borrow_mut().retain(|_, e| e.pass + CACHE_PASSES >= pass));
    SHAPED.with(|c| c.borrow_mut().retain(|_, e| e.pass + CACHE_PASSES >= pass));
}

/// The shaped text for `content` (= hash of `spans` + `style`), cached like layouts.
fn shaped(spans: &[TextSpan], st: &TextStyle, content: u64) -> Rc<Shaped> {
    let pass = PASS.with(Cell::get);
    let hit = SHAPED.with(|c| {
        c.borrow_mut().get_mut(&content).map(|e| {
            e.pass = pass;
            e.shaped.clone()
        })
    });
    if let Some(s) = hit {
        return s;
    }
    let r = resolve(spans, st);
    let cf = as_cf(&r.attr);
    // SAFETY: valid attributed string.
    let ts = (cf.length() > 0).then(|| unsafe { CTTypesetter::with_attributed_string(cf) });
    let utf16: Vec<u16> = r.string.encode_utf16().collect();
    let s = Rc::new(Shaped { r, ts, utf16, unbroken: OnceCell::new() });
    SHAPED.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(content, ShapedEntry { shaped: s.clone(), pass });
    });
    s
}

/// Typographic width including trailing spaces but excluding a trailing hard newline.
fn full_width(line: &CTLine, s: &[u16]) -> f64 {
    let (mut a, mut d, mut l) = (0.0, 0.0, 0.0);
    // SAFETY: out-pointers are valid.
    let w = unsafe { line.typographic_bounds(&mut a, &mut d, &mut l) };
    // SAFETY: plain getters with indices inside the line.
    let r = unsafe { line.string_range() };
    let end = (r.location + r.length) as usize;
    if r.length > 0 && end <= s.len() && is_newline(s[end - 1]) {
        return unsafe { line.offset_for_string_index(end as isize - 1, std::ptr::null_mut()) };
    }
    w
}

fn is_newline(c: u16) -> bool {
    c == 0x0A || c == 0x0D || c == 0x2028 || c == 0x2029
}

fn is_space(c: u16) -> bool {
    c == 0x20 || c == 0x09 || c == 0xA0
}

/// Number of words in `s` (UTF-16) by UAX #29-style boundaries: letters/digits (plus combining
/// marks) form words, `.` `'` `’` join letters and `,` `;` join digits; anything else separates.
fn word_count(s: &[u16]) -> usize {
    let chars: Vec<char> = char::decode_utf16(s.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')).collect();
    let is_mark = |c: char| matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F);
    let is_word = |c: char| c.is_alphanumeric() || is_mark(c);
    let mut count = 0;
    let mut in_word = false;
    for (i, &c) in chars.iter().enumerate() {
        let joins = in_word
            && chars.get(i + 1).is_some_and(|&n| {
                (matches!(c, '.' | '\'' | '\u{2019}') && n.is_alphabetic() && chars[i - 1].is_alphabetic())
                    || (matches!(c, ',' | ';' | '.') && n.is_numeric() && chars[i - 1].is_numeric())
            });
        if is_word(c) || joins {
            if !in_word {
                count += 1;
            }
            in_word = true;
        } else {
            in_word = false;
        }
    }
    count
}

/// TextKit's standard line-break strategy includes `.pushOut`: the last line of a two-line
/// paragraph that holds a single short word takes the previous line's last word with it.
/// Measured with TextKit (`NSLayoutManager`, which matches SwiftUI's breaks) on 12 000 random
/// Latin/Cyrillic paragraphs, exact on all of them: the orphan line is one word of at most 10
/// UTF-16 units (punctuation included), the paragraph has exactly two lines, the moved word fits,
/// and the new last line is narrower than 5/3 of the new first line's width including its
/// trailing space. Longer paragraphs keep their orphan.
fn push_out_orphans(ts: &CTTypesetter, u: &[u16], ranges: &mut [(isize, isize)], width: f64) {
    for i in 1..ranges.len() {
        let (ps, pc) = ranges[i - 1];
        let (ls, lc) = ranges[i];
        let line = &u[ls as usize..(ls + lc) as usize];
        let prev = &u[ps as usize..(ps + pc) as usize];
        let ends_para = (ls + lc) as usize == u.len() || line.last().map(|c| is_newline(*c)).unwrap_or(false);
        let prev_in_para = !prev.last().map(|c| is_newline(*c)).unwrap_or(true);
        let content: Vec<u16> = line.iter().copied().filter(|c| !is_newline(*c)).collect();
        let tl = content.iter().rposition(|c| !is_space(*c)).map(|p| p + 1).unwrap_or(0);
        let orphan = tl > 0 && tl <= 10 && !content[..tl].iter().any(|c| is_space(*c)) && word_count(&content[..tl]) == 1;
        let para_start = i < 2 || ranges[i - 2].0 + ranges[i - 2].1 > 0 && u[(ranges[i - 2].0 + ranges[i - 2].1) as usize - 1] == 0x0A;
        if !(ends_para && prev_in_para && orphan && para_start) {
            continue;
        }
        let ptrim = prev.iter().rposition(|c| !is_space(*c)).map(|p| p + 1).unwrap_or(0);
        let Some(sp) = prev[..ptrim].iter().rposition(|c| is_space(*c)) else { continue };
        let k = sp + 1;
        if !prev[..k].iter().any(|c| !is_space(*c)) {
            continue;
        }
        let new_ls = ps + k as isize;
        let new_lc = (ls + lc) - new_ls;
        // SAFETY: valid ranges inside the typesetter's string.
        let (first, last) = unsafe { (ts.line(CFRange { location: ps, length: k as isize }), ts.line(CFRange { location: new_ls, length: new_lc })) };
        let last_w = line_bounds(&last).0;
        if last_w <= width + 0.001 && 3.0 * last_w < 5.0 * full_width(&first, u) {
            ranges[i - 1] = (ps, k as isize);
            ranges[i] = (new_ls, new_lc);
        }
    }
}

const UNBOUNDED: f64 = 1.0e7;

fn compute(spans: &[TextSpan], st: &TextStyle, p: Proposal, content: u64) -> TextLayout {
    let shaped = shaped(spans, st, content);
    let r = &shaped.r;
    let total = as_cf(&r.attr).length();
    // Line box of the first run's font (a span's own font wins over the environment).
    let base_box = metrics::line_box(
        &spans.iter().find(|s| !s.text.is_empty()).map(|s| span_font(s, st)).unwrap_or_else(|| r.base_font.clone()),
    );
    let base_lh = base_box.0 + base_box.1;
    let Some(ts) = shaped.ts.as_deref() else {
        // Empty Text keeps one line of height (SwiftUI `Text("")`).
        return TextLayout {
            bitmap: None,
            size: metrics::text_size(0.0, base_lh),
            lines: Vec::new(),
            first_baseline: base_box.0,
            last_baseline: base_box.0,
            decorations: Vec::new(),
            synthetic_italic: false,
            scheme: st.scheme,
            string: String::new(),
            content,
            links: Vec::new(),
            truncated: false,
            gradients: Vec::new(),
            attachments: Vec::new(),
        };
    };
    let wrap_width = match p.width {
        Some(w) if w.is_finite() => w.max(0.0),
        _ => UNBOUNDED,
    };
    // Lines that fit vertically (height proposal) and the line limit.
    let mut max_lines = st.line_limit.unwrap_or(usize::MAX).max(1);
    if let Some(hp) = p.height
        && hp.is_finite() {
            let fit = metrics::lines_fitting_height(hp, base_lh, st.line_spacing);
            max_lines = max_lines.min(fit.max(1));
        }
    let single_line_mode = st.line_limit == Some(1);
    let utf16 = &shaped.utf16;
    let unbroken = if single_line_mode {
        shaped.unbroken.get_or_init(|| {
            // SAFETY: this typesetter owns the full attributed string. Hard
            // breaks need the usual remaining-text/ellipsis path below.
            unsafe {
                (ts.suggest_line_break(0, UNBOUNDED) == total)
                    .then(|| ts.line(CFRange { location: 0, length: total }))
            }
        }).as_ref()
    } else {
        None
    };
    // Break into lines.
    let mut ranges: Vec<(isize, isize)> = Vec::new();
    let mut start = 0isize;
    while start < total {
        let count = if unbroken.is_some() {
            total
        } else if single_line_mode {
            // lineLimit(1): only hard newlines break; the line is truncated instead of wrapped.
            // SAFETY: valid typesetter / indices.
            unsafe { ts.suggest_line_break(start, UNBOUNDED) }
        } else {
            unsafe { ts.suggest_line_break(start, wrap_width) }
        };
        let count = count.max(1);
        ranges.push((start, count));
        start += count;
    }
    if !single_line_mode && wrap_width < UNBOUNDED {
        push_out_orphans(ts, utf16, &mut ranges, wrap_width);
    }
    let truncated = ranges.len() > max_lines;
    // Lines dropped (height / line limit) or a line cut by the width: an ellipsis was inserted.
    let mut cut = truncated;
    let mut lines: Vec<CFRetained<CTLine>> = Vec::new();
    let shown = ranges.len().min(max_lines);
    for (i, (s, c)) in ranges.iter().take(shown).enumerate() {
        let last_visible = i + 1 == shown;
        let line_too_wide = |l: &CTLine| line_bounds(l).0 > wrap_width + 0.001;
        if last_visible && truncated {
            // Remaining text as one line, truncated at the end (or middle/head per mode).
            let rest = total - s;
            // SAFETY: valid range.
            let full = unsafe { ts.line(CFRange { location: *s, length: rest }) };
            lines.push(truncate(r, &full, wrap_width.min(if p.width.is_none() { line_bounds(&full).0 } else { wrap_width }), st.truncation, *s + rest - 1));
        } else {
            let line = unbroken.cloned().unwrap_or_else(|| unsafe { ts.line(CFRange { location: *s, length: *c }) });
            if line_too_wide(&line) && p.width.is_some() {
                cut = true;
                lines.push(truncate(r, &line, wrap_width, st.truncation, *s + *c - 1));
            } else {
                lines.push(line);
            }
        }
    }
    // Line box: max above/below over the spans' resolved fonts (incl. markdown code → Menlo:
    // probe, an all-code Geist 13.5 Text is 16 pt tall = Menlo's 13 + 3).
    // An inline image taller than the text grows the line (SwiftUI `Text(Image)`).
    let decl = spans.iter().filter(|sp| !sp.text.is_empty()).fold((0.0f64, 0.0f64), |acc, sp| {
        let (a, d) = metrics::line_box(&span_font(sp, st));
        let (a, d) = match &sp.attachment {
            Some(att) => (a.max(att.ascent()), d.max(att.descent())),
            None => (a, d),
        };
        (acc.0.max(a), acc.1.max(d))
    });
    let decl = if decl == (0.0, 0.0) { base_box } else { decl };
    let mut out = Vec::with_capacity(lines.len());
    let mut y = 0.0;
    let mut max_w: f64 = 0.0;
    for (i, line) in lines.into_iter().enumerate() {
        let (trimmed, _, _, _) = line_bounds(&line);
        // Line box from the declared fonts only: font-fallback runs (CJK → PingFang, emoji) do
        // not grow the line in SwiftUI (measured on zh strings).
        let (a, d) = decl;
        // Wrapped lines report their full typographic width incl. trailing whitespace (probe);
        // alignment uses the visible (trimmed) width like TextKit.
        let w = full_width(&line, utf16);
        if i > 0 {
            y += st.line_spacing;
        }
        let baseline = y + a;
        out.push(TextLine { line, origin: Point::new(0.0, baseline), width: trimmed, ascent: a, descent: d, leading: 0.0 });
        y += a + d;
        max_w = max_w.max(w);
    }
    let width = max_w;
    for tl in out.iter_mut() {
        let factor = match st.alignment {
            TextAlignment::Leading => 0.0,
            TextAlignment::Center => 0.5,
            TextAlignment::Trailing => 1.0,
        };
        tl.origin.x = metrics::align_line_x((width - tl.width) * factor);
    }
    let size = metrics::text_size(width, y);
    let first_baseline = out.first().map(|l| l.origin.y).unwrap_or(0.0);
    let last_baseline = out.last().map(|l| l.origin.y).unwrap_or(0.0);
    let decorations = decorations(r, &out);
    TextLayout {
        bitmap: None,
        size,
        lines: out,
        first_baseline,
        last_baseline,
        decorations,
        synthetic_italic: r.synthetic_italic,
        scheme: st.scheme,
        string: r.string.clone(),
        content,
        links: r.links.clone(),
        truncated: cut,
        gradients: r.gradients.clone(),
        attachments: r.attachments.clone(),
    }
}

fn truncate(r: &Resolved, line: &CTLine, width: f64, mode: TruncationMode, attr_index: isize) -> CFRetained<CTLine> {
    // Token "…" carrying the attributes at the truncation point.
    let idx = attr_index.max(0) as usize;
    let cf = as_cf(&r.attr);
    let len = cf.length() as usize;
    let idx = idx.min(len.saturating_sub(1));
    let sub = r.attr.attributedSubstringFromRange(NSRange::new(idx, 1));
    let tok = NSMutableAttributedString::initWithAttributedString(NSMutableAttributedString::alloc(), &sub);
    tok.replaceCharactersInRange_withString(NSRange::new(0, 1), &NSString::from_str("…"));
    // SAFETY: valid attributed string.
    let token = unsafe { CTLine::with_attributed_string(as_cf(&tok)) };
    if mode == TruncationMode::Middle
        && let Some(l) = truncate_middle(r, line, width, &tok) {
            return l;
        }
    let t = match mode {
        TruncationMode::Head => CTLineTruncationType::Start,
        TruncationMode::Tail => CTLineTruncationType::End,
        TruncationMode::Middle => CTLineTruncationType::Middle,
    };
    // SAFETY: valid line/token.
    unsafe { line.truncated_line(width.max(0.0), t, Some(&token)) }.unwrap_or({
        // Even the token does not fit: SwiftUI still shows the ellipsis.
        token
    })
}

/// TextKit-style middle truncation: removes the fewest characters from the middle, keeping
/// `floor(kept / 2)` at the head and the rest at the tail (measured: SwiftUI keeps one more
/// character than `CTLineCreateTruncatedLine(.middle)`).
fn truncate_middle(r: &Resolved, line: &CTLine, width: f64, tok: &NSMutableAttributedString) -> Option<CFRetained<CTLine>> {
    // SAFETY: plain getter.
    let range = unsafe { line.string_range() };
    let (loc, len) = (range.location as usize, range.length as usize);
    let u: Vec<u16> = r.string.encode_utf16().collect();
    let is_low = |i: usize| i < u.len() && (0xDC00..0xE000).contains(&u[i]);
    for removed in 1..=len {
        let kept = len - removed;
        let mut head = kept / 2;
        let mut tail_start = loc + len - (kept - head);
        if head > 0 && is_low(loc + head) {
            head -= 1;
        }
        if is_low(tail_start) {
            tail_start += 1;
        }
        let s = NSMutableAttributedString::initWithAttributedString(NSMutableAttributedString::alloc(), &r.attr.attributedSubstringFromRange(NSRange::new(loc, head)));
        s.appendAttributedString(tok);
        s.appendAttributedString(&r.attr.attributedSubstringFromRange(NSRange::new(tail_start, loc + len - tail_start)));
        // SAFETY: valid attributed string.
        let cand = unsafe { CTLine::with_attributed_string(as_cf(&s)) };
        if line_bounds(&cand).0 <= width + 0.001 {
            return Some(cand);
        }
    }
    None
}

fn decorations(r: &Resolved, lines: &[TextLine]) -> Vec<Decoration> {
    let mut out = Vec::new();
    for (s, e, underline, color, font) in &r.decorations {
        let fm = font.metrics();
        let ct = font.ct_font();
        // SAFETY: plain getters.
        let (upos, uthick) = unsafe { (ct.underline_position(), ct.underline_thickness()) };
        for tl in lines {
            // SAFETY: plain getter.
            let range = unsafe { tl.line.string_range() };
            let ls = range.location as usize;
            let le = ls + range.length as usize;
            let a = (*s).max(ls);
            let b = (*e).min(le);
            if a >= b {
                continue;
            }
            // SAFETY: indices inside the line's range.
            let x0 = unsafe { tl.line.offset_for_string_index(a as isize, std::ptr::null_mut()) };
            let x1 = unsafe { tl.line.offset_for_string_index(b as isize, std::ptr::null_mut()) };
            let y = if *underline { tl.origin.y - upos } else { tl.origin.y - fm.x_height / 2.0 };
            out.push(Decoration { x0: tl.origin.x + x0, x1: tl.origin.x + x1, y, thickness: uthick.max(0.5), color: *color });
        }
    }
    out
}

/// Per-run vertical shift (user units) emulating SwiftUI's placement of colour bitmap glyphs
/// (Apple Color Emoji `sbix` images). Both renderers snap the image to the pixel grid when its
/// bottom edge lies on a half pixel, but break the tie in opposite directions: Core Graphics
/// rounds up in the context's y-up base space, SwiftUI rounds down on screen (probe over sizes
/// 10…32: emoji at 11/13/15/18/22/26/30 pt sit 1 px lower in SwiftUI, every other size matches).
/// Returns `Some(shift)` for runs whose image bottom lies on a half pixel.
unsafe fn bitmap_run_shifts(ctx: &CGContext, line: &CTLine, origin: Point) -> Vec<Option<f64>> { unsafe {
    let runs = line.glyph_runs();
    let n = runs.count();
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let run = &*(runs.value_at_index(i) as *const CTRun);
        let font = run.attributes().value(kCTFontAttributeName as *const CFString as *const std::ffi::c_void) as *const CTFont;
        if font.is_null() || run.glyph_count() == 0 || !(*font).symbolic_traits().contains(CTFontSymbolicTraits::TraitColorGlyphs) {
            out.push(None);
            continue;
        }
        let mut glyph: CGGlyph = 0;
        let mut pos = CGPoint { x: 0.0, y: 0.0 };
        run.glyphs(CFRange { location: 0, length: 1 }, std::ptr::NonNull::from(&mut glyph));
        run.positions(CFRange { location: 0, length: 1 }, std::ptr::NonNull::from(&mut pos));
        let mut rect = CGRect::default();
        (*font).bounding_rects_for_glyphs(CTFontOrientation::Horizontal, std::ptr::NonNull::from(&glyph), &mut rect, 1);
        // Image bottom edge in our y-down user space (glyph space is y-up), then in the CTM's
        // base space (layer/bitmap pixels, y-up when `d < 0`).
        let user_y = origin.y - pos.y - rect.origin.y;
        let m = CGContext::ctm(Some(ctx));
        let base_y = m.b * origin.x + m.d * user_y + m.ty;
        if m.d > -1e-9 || (base_y - base_y.floor() - 0.5).abs() > 1e-3 {
            out.push(None);
            continue;
        }
        // Half a pixel down on screen = +y in our y-down user space.
        out.push(Some(0.5 / -m.d));
    }
    out
}}

/// One inline image in `r` (text-frame coordinates, y-down) tinted `color`.
fn draw_attachment(ctx: &CGContext, a: &TextAttachment, color: &Color, r: Rect, scheme: ColorScheme, scale: f64) {
    let [cr, cg, cb, ca] = color.resolve(scheme);
    let c = Some(ctx);
    CGContext::save_g_state(c);
    CGContext::translate_ctm(c, r.origin.x, r.origin.y);
    match &a.image {
        AttachmentImage::Path { path, stroke } => {
            CGContext::add_path(c, Some(&path.cg_path()));
            match stroke {
                Some(w) => {
                    CGContext::set_rgb_stroke_color(c, cr, cg, cb, ca);
                    CGContext::set_line_width(c, *w);
                    CGContext::set_line_cap(c, CGLineCap::Round);
                    CGContext::set_line_join(c, CGLineJoin::Round);
                    CGContext::stroke_path(c);
                }
                None => {
                    CGContext::set_rgb_fill_color(c, cr, cg, cb, ca);
                    CGContext::fill_path(c);
                }
            }
        }
        AttachmentImage::Symbol { name, point_size, weight } => {
            let src = crate::view::ImageSource::System(name.clone());
            if let Some(img) = crate::native::render_image(&src, r.size, *point_size, weight.ns_value(), Some(color), scheme, scale) {
                // The bitmap is y-up: flip around the image box in this y-down context.
                CGContext::translate_ctm(c, 0.0, r.size.height);
                CGContext::scale_ctm(c, 1.0, -1.0);
                CGContext::draw_image(c, CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: r.size.width, height: r.size.height } }, Some(&img));
            }
        }
    }
    CGContext::restore_g_state(c);
}

impl TextLayout {
    /// Draws into a y-down context whose origin is the text frame's top-left.
    pub fn draw(&self, ctx: &CGContext) {
        let slices = self.gradient_slices();
        // Offset of the next fragment of each gradient inside its slice box (lines draw in order).
        let mut offsets = vec![0.0; slices.len()];
        for tl in &self.lines {
            CGContext::save_g_state(Some(ctx));
            let skew = if self.synthetic_italic { metrics::SYNTHETIC_ITALIC_SKEW } else { 0.0 };
            // Glyph space is y-up: flip the text matrix in our y-down context.
            let m = CGAffineTransform { a: 1.0, b: 0.0, c: -skew, d: -1.0, tx: 0.0, ty: 0.0 };
            CGContext::set_text_matrix(Some(ctx), m);
            // SAFETY: valid line and context.
            let shifts = unsafe { bitmap_run_shifts(ctx, &tl.line, tl.origin) };
            if !self.gradients.is_empty() {
                // SAFETY: valid line and context.
                unsafe { self.draw_runs_with_gradients(ctx, tl, &shifts, &slices, &mut offsets) };
            } else if shifts.iter().all(|s| s.is_none()) {
                CGContext::set_text_position(Some(ctx), tl.origin.x, tl.origin.y);
                // SAFETY: valid line and context.
                unsafe { tl.line.draw(ctx) };
            } else {
                // SAFETY: run indices come from the line's own run array.
                unsafe {
                    let runs = tl.line.glyph_runs();
                    for (i, s) in shifts.iter().enumerate() {
                        let run = &*(runs.value_at_index(i as isize) as *const CTRun);
                        CGContext::set_text_position(Some(ctx), tl.origin.x, tl.origin.y + s.unwrap_or(0.0));
                        run.draw(ctx, CFRange { location: 0, length: 0 });
                    }
                }
            }
            CGContext::restore_g_state(Some(ctx));
        }
        for d in &self.decorations {
            let [r, g, b, a] = d.color.resolve(self.scheme);
            CGContext::save_g_state(Some(ctx));
            CGContext::set_rgb_stroke_color(Some(ctx), r, g, b, a);
            CGContext::set_line_width(Some(ctx), d.thickness);
            CGContext::set_line_cap(Some(ctx), CGLineCap::Butt);
            CGContext::move_to_point(Some(ctx), d.x0, d.y);
            CGContext::add_line_to_point(Some(ctx), d.x1, d.y);
            CGContext::stroke_path(Some(ctx));
            CGContext::restore_g_state(Some(ctx));
        }
        if !self.attachments.is_empty() {
            self.draw_attachments(ctx);
        }
    }

    /// Inline images at their runs' pen positions, each in its span colour resolved for the
    /// layout's scheme.
    fn draw_attachments(&self, ctx: &CGContext) {
        let m = CGContext::ctm(Some(ctx));
        let scale = (m.a * m.d - m.b * m.c).abs().sqrt().max(1.0);
        for tl in &self.lines {
            // SAFETY: run indices come from the line's own run array; out-pointers are valid.
            unsafe {
                let runs = tl.line.glyph_runs();
                for i in 0..runs.count() {
                    let run = &*(runs.value_at_index(i) as *const CTRun);
                    let Some((a, color)) = run_attachment(run).and_then(|k| self.attachments.get(k)) else { continue };
                    for g in 0..run.glyph_count() {
                        let mut pos = CGPoint { x: 0.0, y: 0.0 };
                        run.positions(CFRange { location: g, length: 1 }, std::ptr::NonNull::from(&mut pos));
                        let r = Rect::new(tl.origin.x + pos.x + a.bounds.origin.x, tl.origin.y - a.bounds.max_y(), a.bounds.size.width, a.bounds.size.height);
                        draw_attachment(ctx, a, color, r, self.scheme, scale);
                    }
                }
            }
        }
    }

    /// Per gradient: total width of its runs laid end to end and the height of its first line —
    /// the CSS `slice` box the gradient's unit points refer to.
    fn gradient_slices(&self) -> Vec<(f64, f64)> {
        let mut out = vec![(0.0, 0.0); self.gradients.len()];
        for tl in &self.lines {
            // SAFETY: run indices come from the line's own run array.
            unsafe {
                let runs = tl.line.glyph_runs();
                for i in 0..runs.count() {
                    let run = &*(runs.value_at_index(i) as *const CTRun);
                    if let Some(g) = run_gradient(run).filter(|g| *g < out.len()) {
                        let w = run.typographic_bounds(CFRange { location: 0, length: 0 }, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
                        if out[g].1 == 0.0 {
                            out[g].1 = tl.ascent + tl.descent;
                        }
                        out[g].0 += w;
                    }
                }
            }
        }
        out
    }

    /// Draws one line run by run: plain runs as usual, gradient runs as a clip of their glyph
    /// outlines filled with their slice of the gradient box.
    unsafe fn draw_runs_with_gradients(&self, ctx: &CGContext, tl: &TextLine, shifts: &[Option<f64>], slices: &[(f64, f64)], offsets: &mut [f64]) { unsafe {
        let runs = tl.line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*(runs.value_at_index(i) as *const CTRun);
            let dy = shifts.get(i as usize).copied().flatten().unwrap_or(0.0);
            let Some(g) = run_gradient(run).filter(|g| *g < slices.len()) else {
                CGContext::set_text_position(Some(ctx), tl.origin.x, tl.origin.y + dy);
                run.draw(ctx, CFRange { location: 0, length: 0 });
                continue;
            };
            let w = run.typographic_bounds(CFRange { location: 0, length: 0 }, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            let mut pos = CGPoint { x: 0.0, y: 0.0 };
            if run.glyph_count() > 0 {
                run.positions(CFRange { location: 0, length: 1 }, std::ptr::NonNull::from(&mut pos));
            }
            let offset = offsets[g];
            offsets[g] += w;
            let (total, h) = slices[g];
            CGContext::save_g_state(Some(ctx));
            CGContext::set_text_drawing_mode(Some(ctx), objc2_core_graphics::CGTextDrawingMode::Clip);
            CGContext::set_text_position(Some(ctx), tl.origin.x, tl.origin.y + dy);
            run.draw(ctx, CFRange { location: 0, length: 0 });
            let top = tl.origin.y - tl.ascent;
            let x0 = tl.origin.x + pos.x - offset;
            crate::canvas::draw_gradient(ctx, &Paint::Linear(self.gradients[g].clone()), crate::geometry::Rect::new(x0, top, total.max(w), h.max(1.0)), self.scheme);
            CGContext::restore_g_state(Some(ctx));
        }
    }}

    /// UTF-16 index of the character nearest to `p` (text selection).
    pub fn index_at(&self, p: Point) -> usize {
        let mut best = 0;
        for (i, tl) in self.lines.iter().enumerate() {
            if p.y >= tl.origin.y - tl.ascent - 0.5 || i == 0 {
                best = i;
            }
        }
        let tl = match self.lines.get(best) {
            Some(t) => t,
            None => return 0,
        };
        // SAFETY: valid line.
        let idx = unsafe { tl.line.string_index_for_position(CGPoint { x: p.x - tl.origin.x, y: 0.0 }) };
        idx.max(0) as usize
    }

    /// Rectangles (text-frame coordinates) covering the UTF-16 range `a..b`.
    pub fn range_rects(&self, a: usize, b: usize) -> Vec<crate::geometry::Rect> {
        let mut out = Vec::new();
        for tl in &self.lines {
            // SAFETY: plain getter.
            let r = unsafe { tl.line.string_range() };
            let ls = r.location as usize;
            let le = ls + r.length as usize;
            let s = a.max(ls);
            let e = b.min(le);
            if s >= e {
                continue;
            }
            let x0 = unsafe { tl.line.offset_for_string_index(s as isize, std::ptr::null_mut()) };
            let x1 = unsafe { tl.line.offset_for_string_index(e as isize, std::ptr::null_mut()) };
            let top = tl.origin.y - tl.ascent;
            out.push(crate::geometry::Rect::new(tl.origin.x + x0, top, x1 - x0, tl.ascent + tl.descent + tl.leading));
        }
        out
    }

    /// The link whose glyphs cover `p` (text-frame coordinates), if any.
    pub fn link_at(&self, p: crate::geometry::Point) -> Option<&TextLink> {
        self.links.iter().find(|l| self.range_rects(l.range.start, l.range.end).iter().any(|r| r.contains(p)))
    }

    /// The UTF-16 range `a..b` of the string (copy): inline images are left out.
    pub fn substring_utf16(&self, a: usize, b: usize) -> String {
        let u: Vec<u16> = self.string.encode_utf16().collect();
        let mut s = String::from_utf16_lossy(&u[a.min(u.len())..b.min(u.len())]);
        if !self.attachments.is_empty() {
            s.retain(|c| c != OBJECT_REPLACEMENT);
        }
        s
    }

    /// The displayed string without inline images (accessibility value).
    pub fn text_string(&self) -> std::borrow::Cow<'_, str> {
        if self.attachments.is_empty() {
            std::borrow::Cow::Borrowed(&self.string)
        } else {
            std::borrow::Cow::Owned(self.string.chars().filter(|&c| c != OBJECT_REPLACEMENT).collect())
        }
    }
}

/// SwiftUI `Text` reported size: line box in whole points vertically, width rounded up to the
/// pixel grid (`scale`) and clamped to a finite width proposal (probe: width 0 → 0).
pub fn reported_size(l: &TextLayout, p: Proposal, scale: f64) -> Size {
    // No epsilon: SwiftUI rounds 87.00001 up to 87.5 (probe, monospaced widths).
    let mut w = (l.size.width * scale).ceil() / scale;
    if let Some(pw) = p.width
        && pw.is_finite() {
            w = w.min(pw.max(0.0));
        }
    Size::new(w, l.size.height)
}

/// Measures `text` in `env` like SwiftUI `Text.sizeThatFits` → (size, first baseline, last baseline).
pub fn measure(text: &Text, env: &Env, p: Proposal) -> (Size, f64, f64) {
    let l = layout_text(&text.spans, &TextStyle::from_env(env), p);
    (reported_size(&l, p, env.display_scale), l.first_baseline, l.last_baseline)
}
