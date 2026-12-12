//! `ComposerField`: the chat composer — a growing multi-line text field with atomic token pills.
//!
//! Ground truth (SwiftUI probes on macOS 26, `sage-rs-lab/KitExtract/composer-probe`, API.md §7a):
//! `TextField("…", text:, axis: .vertical).textFieldStyle(.plain).lineLimit(lo...hi)` is an
//! `AppKitTextField` (wrapping, non-scrolling `NSTextField` cell) at x −2, width +4 inside its
//! platform host; while focused a `_SystemTextFieldFieldEditor` (`NSTextView`, inset 0, line
//! fragment padding 2) edits it and scrolls internally once the content passes the limit.
//! * Height = the wrapping cell's height of the content (TextKit 1 lines without font leading,
//!   rounded up), at least `L(lo)`; more than `hi` lines → `L(hi)`, with
//!   `L(n) = round(dlh + (n − 1)·(dlh + leading))`, `dlh` = `NSLayoutManager.defaultLineHeight`.
//!   A trailing newline counts as a line. SwiftUI's default font (`.body`) is the text-style body
//!   font (`.SFNS-Regular` 13, leading 0.69), not `systemFont(13)`.
//! * Keys: ↩ and ⇧↩ submit (no newline), ⌥↩ / ⇧⌥↩ insert a newline, ⌃↩ a line separator
//!   (U+2028), Esc does nothing, ⇥ moves focus. While IME text is marked SwiftUI writes the marked
//!   text into the binding; `ComposerField` does not (deliberate).
//!
//! Implementation: a flipped host (`KitUIComposerHost`) → borderless `NSScrollView` (x −2,
//! width +4, no scrollers, no elasticity) → `KitUIComposerTextView` (TextKit 1 `NSTextView`,
//! plain text, inset 0, padding 2, `usesFontLeading = false` = the cell's line pitch). Tokens are
//! `NSTextAttachment`s whose cell (`KitUIComposerTokenCell`) draws the pill: one character, so
//! selection, arrows and ⌫ treat a pill as one unit; the pill never changes the line height.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAttachmentAttributeName, NSAttributedStringAttachmentConveniences,
    NSAttributedStringNSExtendedStringDrawing, NSAttributedStringNSStringDrawing, NSAutoresizingMaskOptions, NSBezierPath,
    NSColor, NSCompositingOperation, NSEvent, NSFont, NSFontAttributeName, NSFontTextStyleBody, NSForegroundColorAttributeName,
    NSImage, NSImageSymbolConfiguration, NSLayoutManager, NSPasteboard, NSPasteboardTypeString, NSScrollElasticity,
    NSScrollView, NSSelectionAffinity, NSSpellChecker, NSStringDrawingOptions, NSTextAttachment, NSTextAttachmentCell,
    NSTextContainer,
    NSTextInputClient, NSTextStorage, NSTextView, NSView,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSCopying, NSDictionary, NSMutableAttributedString, NSPoint, NSRange, NSRect, NSSize,
    NSString, NSUndoManager,
};

use super::app::{mtm, retain_with, scheme_of};
use crate::color::{Color, ColorScheme};
use crate::env::Env;
use crate::events::{KeyEvent, KeyPressResult, Modifiers};
use crate::font::Font;
use crate::geometry::{Proposal, Rect, Size};
use crate::guard::contain;
use crate::native::{NativeCx, NativeSpec, NativeView};
use crate::state::Binding;
use crate::view::{IntoView, View};

/// Horizontal overhang of the text view inside its host (SwiftUI: field at x −2, width +4).
pub const COMPOSER_INSET_X: f64 = 2.0;
/// Line fragment padding of the editor (SwiftUI's field editor).
const LINE_PADDING: f64 = 2.0;
/// Default line limit (spec: the chat composer grows 1–8 lines).
pub const DEFAULT_LINE_LIMIT: RangeInclusive<usize> = 1..=8;
/// Private pasteboard type carrying tokens next to the plain-text copy.
pub const TOKENS_PASTEBOARD_TYPE: &str = "com.kit-ui.composer-value";
/// U+FFFC, the attachment character a pill occupies in the text storage.
const ATTACHMENT_CHAR: char = '\u{FFFC}';

// ---------------------------------------------------------------- value types

/// An atomic token shown as a pill (mention of a note/folder/tag, a quote, …). `kind` is opaque
/// to kit-ui (passed to the token style).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Token {
    pub id: String,
    pub label: String,
    pub kind: String,
}

impl Token {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: impl Into<String>) -> Token {
        Token { id: id.into(), label: label.into(), kind: kind.into() }
    }
}

/// The composer's content: plain `text` in which every token appears as its `label`, and the
/// tokens with the UTF-8 byte range of that label in `text` (sorted, non-overlapping).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct ComposerValue {
    pub text: String,
    pub tokens: Vec<(Range<usize>, Token)>,
}

enum Segment<'a> {
    Text(&'a str),
    Token(&'a Token),
}

impl ComposerValue {
    pub fn plain(text: impl Into<String>) -> ComposerValue {
        ComposerValue { text: text.into(), tokens: Vec::new() }
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.tokens.is_empty()
    }
    pub fn push_text(&mut self, s: &str) {
        self.text.push_str(s);
    }
    pub fn push_token(&mut self, token: Token) {
        let start = self.text.len();
        self.text.push_str(&token.label);
        self.tokens.push((start..self.text.len(), token));
    }

    /// Text runs and tokens in order. Tokens with an invalid range (out of bounds, not on char
    /// boundaries, overlapping an earlier token) are shown as plain text.
    fn segments(&self) -> Vec<Segment<'_>> {
        let mut out = Vec::with_capacity(self.tokens.len() * 2 + 1);
        let mut at = 0;
        for (r, t) in &self.tokens {
            let valid = r.start >= at && r.start <= r.end && r.end <= self.text.len() && self.text.is_char_boundary(r.start) && self.text.is_char_boundary(r.end);
            if !valid {
                continue;
            }
            if r.start > at {
                out.push(Segment::Text(&self.text[at..r.start]));
            }
            out.push(Segment::Token(t));
            at = r.end;
        }
        if at < self.text.len() {
            out.push(Segment::Text(&self.text[at..]));
        }
        out
    }
}

/// What ↩ does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ReturnKey {
    /// SwiftUI vertical `TextField` (Sage 1.1.0): ↩ and ⇧↩ submit, ⌥↩ inserts a newline.
    #[default]
    SwiftUI,
    /// ↩ submits, ⇧↩ and ⌥↩ insert a newline.
    ShiftNewline,
}

/// Look of a token pill. Every metric is clamped so the pill never changes the line height.
#[derive(Clone, Debug, PartialEq)]
pub struct TokenStyle {
    pub fill: Color,
    pub text: Color,
    /// Label font; `None` = the field font, 1 pt smaller.
    pub font: Option<Font>,
    pub corner_radius: f64,
    /// Horizontal padding inside the pill (each side).
    pub padding_h: f64,
    /// Pill height; `None` (or anything taller) = the font's ascent + descent.
    pub height: Option<f64>,
    /// SF Symbol drawn before the label (label-font size), 4 pt gap.
    pub leading_icon: Option<String>,
    /// Icon tint; `None` = `text`.
    pub icon_color: Option<Color>,
}

impl Default for TokenStyle {
    fn default() -> TokenStyle {
        TokenStyle {
            fill: Color::dynamic(Color::BLACK.opacity(0.06), Color::WHITE.opacity(0.1)),
            text: Color::PRIMARY,
            font: None,
            corner_radius: 6.0,
            padding_h: 6.0,
            height: None,
            leading_icon: None,
            icon_color: None,
        }
    }
}

impl Hash for TokenStyle {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.fill.hash(h);
        self.text.hash(h);
        self.font.hash(h);
        self.corner_radius.to_bits().hash(h);
        self.padding_h.to_bits().hash(h);
        self.height.map(f64::to_bits).hash(h);
        self.leading_icon.hash(h);
        self.icon_color.hash(h);
    }
}

/// Look of the trigger word being typed at the caret (`@pla` while a mention popover is open; the
/// word [`query_at_end`] finds in the text before the caret): text colour + a rounded fill behind
/// it. Display only — layout-manager temporary attributes and background drawing: the value, undo
/// and metrics never change. Nothing is styled while a selection is non-empty or IME text is marked.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryStyle {
    pub trigger: char,
    pub text: Color,
    pub fill: Color,
    pub corner_radius: f64,
    /// Fill overhang left and right of the word (the text does not move).
    pub padding_h: f64,
}

impl Hash for QueryStyle {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.trigger.hash(h);
        self.text.hash(h);
        self.fill.hash(h);
        self.corner_radius.to_bits().hash(h);
        self.padding_h.to_bits().hash(h);
    }
}

pub type TokenStyleFn = Rc<dyn Fn(&Token) -> TokenStyle>;
pub type ComposerKeyFn = Rc<dyn Fn(&KeyEvent) -> KeyPressResult>;

// ---------------------------------------------------------------- fonts and metrics

thread_local! {
    static BODY_FONT: RefCell<Option<Retained<NSFont>>> = const { RefCell::new(None) };
    static MEASURER: RefCell<Option<Measurer>> = const { RefCell::new(None) };
    static DEFAULT_LAYOUT: RefCell<Option<Retained<NSLayoutManager>>> = const { RefCell::new(None) };
    static HEIGHTS: RefCell<HashMap<u64, (usize, f64)>> = RefCell::new(HashMap::new());
}

/// The field's NSFont: the env font, or SwiftUI's default `.body` = the body text-style font.
fn field_ns_font(font: Option<&Font>) -> Retained<NSFont> {
    if let Some(f) = font {
        return f.ns_font();
    }
    if let Some(f) = BODY_FONT.with(|b| b.borrow().clone()) {
        return f;
    }
    // SAFETY: AppKit constant; empty options dictionary.
    let f = unsafe { NSFont::preferredFontForTextStyle_options(NSFontTextStyleBody, &NSDictionary::new()) };
    BODY_FONT.with(|b| *b.borrow_mut() = Some(f.clone()));
    f
}

/// Line pitch of TextKit 1 without font leading (= the wrapping cell's line height).
fn line_pitch(font: &NSFont) -> f64 {
    font.ascender().round() + (-font.descender()).round()
}

struct Measurer {
    storage: Retained<NSTextStorage>,
    layout: Retained<NSLayoutManager>,
    container: Retained<NSTextContainer>,
}

fn make_layout(size: NSSize) -> (Retained<NSTextStorage>, Retained<NSLayoutManager>, Retained<NSTextContainer>) {
    let storage = NSTextStorage::new();
    let layout = NSLayoutManager::new();
    layout.setUsesFontLeading(false);
    storage.addLayoutManager(&layout);
    let container = NSTextContainer::initWithSize(NSTextContainer::alloc(), size);
    container.setLineFragmentPadding(LINE_PADDING);
    layout.addTextContainer(&container);
    (storage, layout, container)
}

/// The shared measuring TextKit 1 stack (no `RefCell` borrow is held while AppKit lays out).
fn with_measurer<R>(f: impl FnOnce(&Measurer) -> R) -> R {
    let m = MEASURER.with(|m| {
        let mut m = m.borrow_mut();
        let m = m.get_or_insert_with(|| {
            let (storage, layout, container) = make_layout(NSSize::new(100.0, 1.0e7));
            Measurer { storage, layout, container }
        });
        Measurer { storage: m.storage.clone(), layout: m.layout.clone(), container: m.container.clone() }
    });
    f(&m)
}

/// SwiftUI's limit height for `n` lines: `round(dlh + (n − 1)·(dlh + leading))`, `dlh` from a
/// default `NSLayoutManager` (font leading on).
fn limit_height(font: &NSFont, n: usize) -> f64 {
    let lm = DEFAULT_LAYOUT.with(|l| l.borrow_mut().get_or_insert_with(NSLayoutManager::new).clone());
    let dlh = lm.defaultLineHeightForFont(font);
    (dlh + n.saturating_sub(1) as f64 * (dlh + font.leading())).round()
}

/// (lines incl. a trailing empty line, content height rounded up) of `attr` wrapped at `width`.
fn measure_attributed(attr: &NSAttributedString, width: f64) -> (usize, f64) {
    with_measurer(|m| {
        m.storage.setAttributedString(attr);
        m.container.setContainerSize(NSSize::new(width + 2.0 * COMPOSER_INSET_X, 1.0e7));
        m.layout.ensureLayoutForTextContainer(&m.container);
        let used = m.layout.usedRectForTextContainer(&m.container);
        let glyphs = m.layout.numberOfGlyphs();
        let mut lines = 0;
        let mut g = 0;
        while g < glyphs {
            let mut range = NSRange::new(0, 0);
            // SAFETY: valid glyph index and out pointer.
            unsafe { m.layout.lineFragmentRectForGlyphAtIndex_effectiveRange(g, &mut range) };
            lines += 1;
            g = (range.location + range.length).max(g + 1);
        }
        if m.layout.extraLineFragmentRect().size.height > 0.0 {
            lines += 1;
        }
        let h = ((used.size.height * 1.0e6).round() / 1.0e6).ceil();
        (lines.max(1), h)
    })
}

/// Height SwiftUI gives a vertical `TextField` showing `value` at `width` (the host width) in
/// `font` (`None` = SwiftUI's default `.body`) with `.lineLimit(lines)`; pills styled by `style`.
pub fn composer_height(value: &ComposerValue, font: Option<&Font>, width: f64, lines: RangeInclusive<usize>, style: Option<&dyn Fn(&Token) -> TokenStyle>) -> f64 {
    let ns = field_ns_font(font);
    let (lo, hi) = (*lines.start().max(&1), *lines.end().max(lines.start()).max(&1));
    let default_style = |_: &Token| TokenStyle::default();
    let style: &dyn Fn(&Token) -> TokenStyle = style.unwrap_or(&default_style);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    font.hash(&mut hasher);
    width.to_bits().hash(&mut hasher);
    for (_, t) in &value.tokens {
        style(t).hash(&mut hasher);
    }
    let key = hasher.finish();
    let measured = HEIGHTS.with(|c| c.borrow().get(&key).copied());
    let (count, content) = match measured {
        Some(m) => m,
        None => {
            let attr = build_attributed(value, &ns, &NSColor::textColor(), style);
            let m = measure_attributed(&attr, width.max(0.0));
            HEIGHTS.with(|c| {
                let mut c = c.borrow_mut();
                if c.len() >= 128 {
                    c.clear();
                }
                c.insert(key, m);
            });
            m
        }
    };
    if count > hi {
        limit_height(&ns, hi)
    } else {
        content.max(limit_height(&ns, lo))
    }
}

// ---------------------------------------------------------------- attributed text

fn text_attributes(font: &NSFont, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: AppKit attribute-name constants.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let vals: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    NSDictionary::from_slices(&keys, &vals)
}

fn plain_attributed(s: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    let attrs = text_attributes(font, color);
    // SAFETY: valid string and attribute dictionary.
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attrs)) }
}

fn token_attributed(token: &Token, style: TokenStyle, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    let cell = TokenCell::new(token.clone(), style, font);
    let attachment = NSTextAttachment::new();
    let base: &NSTextAttachmentCell = &cell;
    attachment.setAttachmentCell(Some(ProtocolObject::from_ref(base)));
    let s = NSMutableAttributedString::new();
    s.setAttributedString(&NSAttributedString::attributedStringWithAttachment(&attachment));
    let len = s.length();
    // SAFETY: AppKit attribute-name constants; range within the string.
    unsafe {
        s.addAttribute_value_range(NSFontAttributeName, font.as_ref(), NSRange::new(0, len));
        s.addAttribute_value_range(NSForegroundColorAttributeName, color.as_ref(), NSRange::new(0, len));
    }
    Retained::into_super(s)
}

fn build_attributed(value: &ComposerValue, font: &NSFont, color: &NSColor, style: &dyn Fn(&Token) -> TokenStyle) -> Retained<NSAttributedString> {
    let out = NSMutableAttributedString::new();
    for seg in value.segments() {
        match seg {
            Segment::Text(s) => out.appendAttributedString(&plain_attributed(s, font, color)),
            Segment::Token(t) => out.appendAttributedString(&token_attributed(t, style(t), font, color)),
        }
    }
    Retained::into_super(out)
}

/// The token behind the attachment at UTF-16 index `i`, if it is one of ours.
fn token_at(s: &NSAttributedString, i: usize) -> Option<Token> {
    // SAFETY: AppKit constant; index < length (caller); null effective range.
    let obj = unsafe { s.attribute_atIndex_effectiveRange(NSAttachmentAttributeName, i, std::ptr::null_mut()) }?;
    let attachment = obj.downcast::<NSTextAttachment>().ok()?;
    let cell = attachment.attachmentCell()?;
    let any: &AnyObject = cell.as_ref();
    any.downcast_ref::<TokenCell>().map(|c| c.ivars().token.clone())
}

/// Value of `range` (UTF-16) of `s`: attachment characters become their token's label.
fn extract_value(s: &NSAttributedString, range: NSRange) -> ComposerValue {
    let full = s.string();
    let mut out = ComposerValue::default();
    let end = range.location + range.length;
    let mut u = 0usize;
    for c in full.to_string().chars() {
        let w = c.len_utf16();
        if u >= end {
            break;
        }
        if u >= range.location {
            if c == ATTACHMENT_CHAR {
                if let Some(t) = token_at(s, u) {
                    out.push_token(t);
                }
            } else {
                out.text.push(c);
            }
        }
        u += w;
    }
    out
}

/// The word `text` ends with when it starts with `trigger` at the start of `text` or after
/// whitespace / a pill: `"hi @pla"` → `Some("pla")`.
pub fn query_at_end(text: &str, trigger: char) -> Option<&str> {
    let start = text.rfind(|c: char| c.is_whitespace() || c == ATTACHMENT_CHAR).map(|i| i + text[i..].chars().next().map_or(1, char::len_utf8)).unwrap_or(0);
    let word = &text[start..];
    word.strip_prefix(trigger)
}

// ---------------------------------------------------------------- token cell

pub struct TokenIvars {
    token: Token,
    style: TokenStyle,
    label_font: Retained<NSFont>,
    size: NSSize,
    /// Distance of the pill's bottom below the baseline (negative cell baseline offset).
    below: f64,
    label_width: f64,
    icon_width: f64,
}

define_class!(
    /// Draws one token pill; one attachment character in the text.
    #[unsafe(super(NSTextAttachmentCell, objc2_app_kit::NSCell, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIComposerTokenCell"]
    #[ivars = TokenIvars]
    pub struct TokenCell;

    impl TokenCell {
        #[unsafe(method(cellSize))]
        fn cell_size(&self) -> NSSize {
            self.ivars().size
        }

        #[unsafe(method(cellBaselineOffset))]
        fn cell_baseline_offset(&self) -> NSPoint {
            NSPoint::new(0.0, -self.ivars().below)
        }

        #[unsafe(method(wantsToTrackMouse))]
        fn wants_to_track_mouse(&self) -> bool {
            false
        }

        #[unsafe(method(drawWithFrame:inView:))]
        fn draw_with_frame(&self, frame: NSRect, view: Option<&NSView>) {
            contain("TokenCell.drawWithFrame:inView:", || self.draw(frame, view));
        }

        #[unsafe(method(drawWithFrame:inView:characterIndex:layoutManager:))]
        fn draw_with_frame_index(&self, frame: NSRect, view: Option<&NSView>, _index: usize, _lm: &NSLayoutManager) {
            contain("TokenCell.drawWithFrame:inView:characterIndex:layoutManager:", || self.draw(frame, view));
        }
    }
);

impl TokenCell {
    fn new(token: Token, style: TokenStyle, field_font: &NSFont) -> Retained<TokenCell> {
        let label_font = match &style.font {
            Some(f) => f.ns_font(),
            None => {
                let size = (field_font.pointSize() - 1.0).max(1.0);
                NSFont::fontWithDescriptor_size(&field_font.fontDescriptor(), size).unwrap_or_else(|| field_font.retain())
            }
        };
        let label = plain_attributed(&token.label, &label_font, &NSColor::textColor());
        let label_width = label.size().width.ceil();
        let icon_width = style.leading_icon.as_deref().and_then(|n| symbol(n, &label_font, &NSColor::textColor())).map(|i| i.size().width.ceil() + 4.0).unwrap_or(0.0);
        let asc = field_font.ascender();
        let desc = -field_font.descender();
        let full = asc + desc;
        let h = style.height.map_or(full, |h| h.min(full)).max(1.0);
        let below = desc - (full - h) / 2.0;
        let size = NSSize::new(style.padding_h * 2.0 + icon_width + label_width, h);
        let this = TokenCell::alloc(mtm()).set_ivars(TokenIvars { token, style, label_font, size, below, label_width, icon_width });
        // SAFETY: NSCell's designated initializer for an image/attachment cell.
        unsafe { msg_send![super(this), init] }
    }

    fn draw(&self, frame: NSRect, view: Option<&NSView>) {
        let iv = self.ivars();
        let scheme = view.map(|v| scheme_of(&v.effectiveAppearance())).unwrap_or(ColorScheme::Light);
        let r = NSRect::new(frame.origin, iv.size);
        let radius = iv.style.corner_radius.min(r.size.height / 2.0).min(r.size.width / 2.0);
        iv.style.fill.ns(scheme).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).fill();
        let text = iv.style.text.ns(scheme);
        // Label line box centred in the pill; drawn at its baseline (flipped view: y grows down).
        let asc = iv.label_font.ascender();
        let desc = -iv.label_font.descender();
        let baseline = r.origin.y + (r.size.height - (asc + desc)) / 2.0 + asc;
        let mut x = r.origin.x + iv.style.padding_h;
        if let Some(name) = &iv.style.leading_icon {
            let tint = iv.style.icon_color.map(|c| c.ns(scheme)).unwrap_or_else(|| text.clone());
            if let Some(img) = symbol(name, &iv.label_font, &tint) {
                let s = img.size();
                let ir = NSRect::new(NSPoint::new(x, r.origin.y + (r.size.height - s.height) / 2.0), s);
                // SAFETY: no hints dictionary.
                unsafe { img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(ir, NSRect::ZERO, NSCompositingOperation::SourceOver, 1.0, true, None) };
            }
            x += iv.icon_width;
        }
        let label = plain_attributed(&iv.token.label, &iv.label_font, &text);
        let rect = NSRect::new(NSPoint::new(x, baseline), NSSize::new(iv.label_width + 1.0, asc + desc));
        label.drawWithRect_options_context(rect, NSStringDrawingOptions::empty(), None);
    }
}

/// SF Symbol at `font`'s size tinted `tint`.
fn symbol(name: &str, font: &NSFont, tint: &NSColor) -> Option<Retained<NSImage>> {
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(font.pointSize(), 0.0);
    let colors = NSArray::from_retained_slice(&[tint.copy()]);
    let palette = NSImageSymbolConfiguration::configurationWithPaletteColors(&colors);
    let cfg = size.configurationByApplyingConfiguration(&palette);
    img.imageWithSymbolConfiguration(&cfg)
}

// ---------------------------------------------------------------- text view

#[derive(Clone, Default)]
struct Config {
    value: Option<Binding<ComposerValue>>,
    cx: NativeCx,
    on_key: Option<ComposerKeyFn>,
    on_escape: Option<Rc<dyn Fn()>>,
    return_key: ReturnKey,
    placeholder: Rc<str>,
    placeholder_color: Option<Color>,
    token_style: Option<TokenStyleFn>,
    query_style: Option<QueryStyle>,
    font: Option<Font>,
}

impl Config {
    fn style(&self, t: &Token) -> TokenStyle {
        self.token_style.as_ref().map(|f| f(t)).unwrap_or_default()
    }
}

/// What the storage was last built with (a change rebuilds it).
#[derive(Clone, PartialEq)]
struct Applied {
    font: Option<Font>,
    color: [f64; 4],
    styles: u64,
}

/// The query word currently styled: UTF-16 range + hash of (style, scheme).
#[derive(Clone, Copy, PartialEq)]
struct QueryApplied {
    start: usize,
    len: usize,
    key: u64,
}

pub struct ComposerIvars {
    cfg: RefCell<Config>,
    /// The value last written to / read from the binding.
    last: RefCell<ComposerValue>,
    applied: RefCell<Option<Applied>>,
    /// Modifiers of the key event being interpreted (doCommandBySelector: has no event).
    mods: Cell<Modifiers>,
    undo: Retained<NSUndoManager>,
    ns_font: RefCell<Option<Retained<NSFont>>>,
    query: Cell<Option<QueryApplied>>,
}

define_class!(
    /// The composer's editor: TextKit 1, plain text + token attachments.
    #[unsafe(super(NSTextView, objc2_app_kit::NSText, NSView, objc2_app_kit::NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIComposerTextView"]
    #[ivars = ComposerIvars]
    pub struct ComposerTextView;

    impl ComposerTextView {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, ev: &NSEvent) {
            if contain("ComposerTextView.keyDown:", || self.intercept_key(ev)).unwrap_or(false) {
                return;
            }
            self.ivars().mods.set(Modifiers::from_ns(ev.modifierFlags()));
            // SAFETY: NSTextView's own key handling (interpretKeyEvents → doCommandBySelector:).
            let _: () = unsafe { msg_send![super(self), keyDown: ev] };
            self.ivars().mods.set(Modifiers::NONE);
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, command: Sel) {
            if contain("ComposerTextView.doCommandBySelector:", || self.command(command)).unwrap_or(true) {
                return;
            }
            // SAFETY: default handling of an unhandled command.
            let _: () = unsafe { msg_send![super(self), doCommandBySelector: command] };
        }

        #[unsafe(method(didChangeText))]
        fn did_change_text(&self) {
            // SAFETY: NSTextView posts NSTextDidChangeNotification and updates its state.
            let _: () = unsafe { msg_send![super(self), didChangeText] };
            contain("ComposerTextView.didChangeText", || {
                self.text_changed();
                self.update_query(true);
            });
        }

        #[unsafe(method(setSelectedRanges:affinity:stillSelecting:))]
        fn set_selected_ranges(&self, ranges: &NSArray<AnyObject>, affinity: NSSelectionAffinity, still: bool) {
            // SAFETY: NSTextView's selection setter (every selection change goes through it).
            let _: () = unsafe { msg_send![super(self), setSelectedRanges: ranges, affinity: affinity, stillSelecting: still] };
            contain("ComposerTextView.setSelectedRanges:", || self.update_query(false));
        }

        /// The query fill goes under the text (the text view draws no background of its own).
        #[unsafe(method(drawViewBackgroundInRect:))]
        fn draw_view_background(&self, rect: NSRect) {
            // SAFETY: NSTextView background drawing.
            let _: () = unsafe { msg_send![super(self), drawViewBackgroundInRect: rect] };
            contain("ComposerTextView.drawViewBackgroundInRect:", || self.draw_query_fill());
        }

        #[unsafe(method(undoManager))]
        fn undo_manager(&self) -> *mut NSUndoManager {
            Retained::as_ptr(&self.ivars().undo) as *mut NSUndoManager
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: NSResponder override.
            let ok: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if ok {
                contain("ComposerTextView.becomeFirstResponder", || {
                    self.settle_scroll(true);
                    self.set_focused(true);
                });
            }
            ok
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: NSResponder override.
            let ok: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if ok {
                contain("ComposerTextView.resignFirstResponder", || {
                    self.settle_scroll(false);
                    self.set_focused(false);
                });
            }
            ok
        }

        /// No drag destination: drops go to the kit-ui host (`.on_drop` around the composer).
        #[unsafe(method(acceptableDragTypes))]
        fn acceptable_drag_types(&self) -> *mut NSArray<NSString> {
            Retained::autorelease_return(NSArray::new())
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            contain("ComposerTextView.copy:", || self.copy_to(&NSPasteboard::generalPasteboard()));
        }

        #[unsafe(method(cut:))]
        fn cut(&self, _sender: Option<&AnyObject>) {
            contain("ComposerTextView.cut:", || {
                self.copy_to(&NSPasteboard::generalPasteboard());
                let sel = self.selectedRange();
                if sel.length > 0 {
                    self.replace(sel, &NSAttributedString::new());
                }
            });
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            contain("ComposerTextView.paste:", || self.paste_from(&NSPasteboard::generalPasteboard()));
        }

        #[unsafe(method(pasteAsPlainText:))]
        fn paste_plain(&self, _sender: Option<&AnyObject>) {
            contain("ComposerTextView.pasteAsPlainText:", || self.paste_from(&NSPasteboard::generalPasteboard()));
        }

        #[unsafe(method(pasteAsRichText:))]
        fn paste_rich(&self, _sender: Option<&AnyObject>) {
            contain("ComposerTextView.pasteAsRichText:", || self.paste_from(&NSPasteboard::generalPasteboard()));
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            // SAFETY: NSTextView drawing.
            let _: () = unsafe { msg_send![super(self), drawRect: dirty] };
            contain("ComposerTextView.drawRect:", || self.draw_placeholder());
        }

        /// Whole-point document height = the cell's rounded-up content height (the last line of a
        /// font with leading is shorter by the leading in TextKit 1).
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let size = NSSize::new(size.width, ((size.height * 1.0e6).round() / 1.0e6).ceil());
            // SAFETY: NSView frame setter.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
        }
    }
);

impl ComposerTextView {
    fn new() -> Retained<ComposerTextView> {
        let (storage, _layout, container) = make_layout(NSSize::new(100.0, 1.0e7));
        container.setWidthTracksTextView(true);
        let this = ComposerTextView::alloc(mtm()).set_ivars(ComposerIvars {
            cfg: RefCell::new(Config::default()),
            last: RefCell::new(ComposerValue::default()),
            applied: RefCell::new(None),
            mods: Cell::new(Modifiers::NONE),
            undo: NSUndoManager::new(mtm()),
            ns_font: RefCell::new(None),
            query: Cell::new(None),
        });
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(100.0, 16.0));
        // SAFETY: NSTextView's TextKit 1 designated initializer.
        let tv: Retained<ComposerTextView> = unsafe { msg_send![super(this), initWithFrame: frame, textContainer: &*container] };
        // The text view does not own its storage in a hand-built TextKit 1 stack.
        retain_with(&tv, &STORAGE_KEY, &storage);
        tv.setTextContainerInset(NSSize::ZERO);
        tv.setRichText(false);
        tv.setImportsGraphics(false);
        tv.setAllowsImageEditing(false);
        tv.setUsesFontPanel(false);
        tv.setUsesRuler(false);
        tv.setUsesFindBar(false);
        tv.setDrawsBackground(false);
        tv.setAllowsUndo(true);
        tv.setDisplaysLinkToolTips(false);
        tv.setAutomaticLinkDetectionEnabled(false);
        tv.setAutomaticDataDetectionEnabled(false);
        tv.setAutomaticTextCompletionEnabled(false);
        // Substitutions/corrections follow the system settings (Keyboard → Text Input).
        tv.setAutomaticSpellingCorrectionEnabled(NSSpellChecker::isAutomaticSpellingCorrectionEnabled());
        tv.setAutomaticTextReplacementEnabled(NSSpellChecker::isAutomaticTextReplacementEnabled());
        tv.setAutomaticQuoteSubstitutionEnabled(NSSpellChecker::isAutomaticQuoteSubstitutionEnabled());
        tv.setAutomaticDashSubstitutionEnabled(NSSpellChecker::isAutomaticDashSubstitutionEnabled());
        tv.setVerticallyResizable(true);
        tv.setHorizontallyResizable(false);
        tv.setMinSize(NSSize::ZERO);
        tv.setMaxSize(NSSize::new(1.0e7, 1.0e7));
        tv.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        tv
    }

    fn storage(&self) -> Option<Retained<NSTextStorage>> {
        // SAFETY: plain getter.
        unsafe { self.textStorage() }
    }

    fn font(&self) -> Retained<NSFont> {
        self.ivars().ns_font.borrow().clone().unwrap_or_else(|| field_ns_font(None))
    }

    fn text_color(&self) -> Retained<NSColor> {
        let cx = self.ivars().cfg.borrow().cx.clone();
        cx.foreground().ns(cx.scheme())
    }

    /// `on_key` first (not while IME text is marked). `true` = consumed.
    fn intercept_key(&self, ev: &NSEvent) -> bool {
        if self.hasMarkedText() {
            return false;
        }
        let hook = self.ivars().cfg.borrow().on_key.clone();
        match hook {
            Some(f) => f(&KeyEvent::from_ns(ev)) == KeyPressResult::Handled,
            None => false,
        }
    }

    /// `true` = handled (no default command).
    fn command(&self, command: Sel) -> bool {
        // NSTextView's Esc / ⌥Esc completion opens a menu: never.
        if command == sel!(complete:) {
            return true;
        }
        let cfg = self.ivars().cfg.borrow().clone();
        if let Some(key) = super::text_field::command_key(command)
            && cfg.cx.key_press(key) == KeyPressResult::Handled
        {
            return true;
        }
        if command == sel!(cancelOperation:) {
            if let Some(f) = &cfg.on_escape {
                f();
            }
            return true;
        }
        if command == sel!(insertNewline:) {
            if cfg.return_key == ReturnKey::ShiftNewline && self.ivars().mods.get().contains(Modifiers::SHIFT) {
                self.insert_plain("\n");
                return true;
            }
            if let Some(f) = &cfg.cx.on_submit {
                f();
            }
            return true;
        }
        if command == sel!(insertTab:) || command == sel!(insertBacktab:) {
            if let Some(w) = self.window() {
                if command == sel!(insertTab:) {
                    w.selectNextKeyView(None);
                } else {
                    w.selectPreviousKeyView(None);
                }
            }
            return true;
        }
        false
    }

    fn set_focused(&self, on: bool) {
        let focused = self.ivars().cfg.borrow().cx.focused.clone();
        if let Some(f) = focused
            && f.get() != on
        {
            f.set(on);
        }
    }

    fn is_first_responder(&self) -> bool {
        self.window()
            .and_then(|w| w.firstResponder())
            .is_some_and(|r| std::ptr::eq(Retained::as_ptr(&r).cast::<u8>(), (self as *const ComposerTextView).cast::<u8>()))
    }

    /// Content that overflows the field: while editing the caret stays visible (field editor);
    /// otherwise the top lines show, like SwiftUI's unfocused cell.
    fn settle_scroll(&self, editing: bool) {
        let Some(scroll) = self.enclosingScrollView() else { return };
        let clip = scroll.contentView();
        if editing && self.frame().size.height > clip.bounds().size.height + 0.5 {
            self.scrollRangeToVisible(self.selectedRange());
        } else {
            clip.scrollToPoint(NSPoint::ZERO);
            scroll.reflectScrolledClipView(&clip);
        }
    }

    /// Storage → binding (never while IME text is marked).
    fn text_changed(&self) {
        if self.hasMarkedText() {
            return;
        }
        let Some(storage) = self.storage() else { return };
        let value = extract_value(&storage, NSRange::new(0, storage.length()));
        if *self.ivars().last.borrow() == value {
            return;
        }
        *self.ivars().last.borrow_mut() = value.clone();
        let binding = self.ivars().cfg.borrow().value.clone();
        if let Some(b) = binding {
            b.set(value);
        }
    }

    /// Replaces `range` with `with` as one undoable user edit (binding updated).
    fn replace(&self, range: NSRange, with: &NSAttributedString) -> bool {
        if self.hasMarkedText() {
            self.unmarkText();
        }
        let Some(storage) = self.storage() else { return false };
        let len = storage.length();
        let range = NSRange::new(range.location.min(len), range.length.min(len - range.location.min(len)));
        if !self.shouldChangeTextInRange_replacementString(range, Some(&with.string())) {
            return false;
        }
        storage.replaceCharactersInRange_withAttributedString(range, with);
        self.setSelectedRange(NSRange::new(range.location + with.length(), 0));
        self.didChangeText();
        true
    }

    fn insert_plain(&self, s: &str) -> bool {
        let a = plain_attributed(s, &self.font(), &self.text_color());
        self.replace(self.selectedRange(), &a)
    }

    fn token_string(&self, token: &Token) -> Retained<NSAttributedString> {
        let style = self.ivars().cfg.borrow().style(token);
        token_attributed(token, style, &self.font(), &self.text_color())
    }

    fn value_string(&self, value: &ComposerValue) -> Retained<NSAttributedString> {
        let cfg = self.ivars().cfg.borrow().clone();
        build_attributed(value, &self.font(), &self.text_color(), &|t| cfg.style(t))
    }

    fn copy_to(&self, pb: &NSPasteboard) {
        let sel = self.selectedRange();
        let Some(storage) = self.storage() else { return };
        if sel.length == 0 {
            return;
        }
        let v = extract_value(&storage, sel);
        pb.clearContents();
        // SAFETY: AppKit pasteboard type constant.
        unsafe { pb.setString_forType(&NSString::from_str(&v.text), NSPasteboardTypeString) };
        pb.setString_forType(&NSString::from_str(&value_to_json(&v)), &NSString::from_str(TOKENS_PASTEBOARD_TYPE));
    }

    fn paste_from(&self, pb: &NSPasteboard) {
        let value = pb
            .stringForType(&NSString::from_str(TOKENS_PASTEBOARD_TYPE))
            .and_then(|s| value_from_json(&s.to_string()))
            // SAFETY: AppKit pasteboard type constant.
            .or_else(|| unsafe { pb.stringForType(NSPasteboardTypeString) }.map(|s| ComposerValue::plain(s.to_string())));
        if let Some(v) = value {
            let a = self.value_string(&v);
            self.replace(self.selectedRange(), &a);
        }
    }

    fn draw_placeholder(&self) {
        let (placeholder, color) = {
            let cfg = self.ivars().cfg.borrow();
            (cfg.placeholder.clone(), cfg.placeholder_color)
        };
        if placeholder.is_empty() || self.hasMarkedText() || self.storage().is_none_or(|s| s.length() > 0) {
            return;
        }
        let font = self.font();
        let scheme = scheme_of(&self.effectiveAppearance());
        let color = color.map(|c| c.ns(scheme)).unwrap_or_else(NSColor::placeholderTextColor);
        let Some(lm) = (unsafe { self.layoutManager() }) else { return };
        let origin = self.textContainerOrigin();
        let baseline = origin.y + lm.defaultBaselineOffsetForFont(&font);
        let width = (self.bounds().size.width - 2.0 * LINE_PADDING).max(0.0);
        let s = plain_attributed(&placeholder, &font, &color);
        let rect = NSRect::new(NSPoint::new(origin.x + LINE_PADDING, baseline), NSSize::new(width, line_pitch(&font)));
        s.drawWithRect_options_context(rect, NSStringDrawingOptions::TruncatesLastVisibleLine, None);
    }

    /// UTF-16 range of the styled query word ending at the caret, if a `QueryStyle` is set.
    fn query_range(&self, trigger: char) -> Option<NSRange> {
        let sel = self.selectedRange();
        if sel.length > 0 || self.hasMarkedText() {
            return None;
        }
        let before = self.text_before_caret();
        let q = query_at_end(&before, trigger)?;
        let len = trigger.len_utf16() + q.encode_utf16().count();
        Some(NSRange::new(sel.location.checked_sub(len)?, len))
    }

    /// Re-applies the query styling after an edit (`force`: temporary attributes may have shifted),
    /// a selection or a style/scheme change. Display only.
    fn update_query(&self, force: bool) {
        let (style, scheme) = {
            let cfg = self.ivars().cfg.borrow();
            (cfg.query_style.clone(), cfg.cx.scheme())
        };
        let next = style.as_ref().and_then(|s| {
            let r = self.query_range(s.trigger)?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.hash(&mut h);
            scheme.hash(&mut h);
            Some(QueryApplied { start: r.location, len: r.length, key: h.finish() })
        });
        let prev = self.ivars().query.get();
        if prev == next && !force {
            return;
        }
        self.ivars().query.set(next);
        // SAFETY: plain getter.
        let (Some(lm), Some(storage)) = (unsafe { self.layoutManager() }, self.storage()) else { return };
        let len = storage.length();
        // SAFETY: AppKit attribute-name constant; ranges clamped to the storage.
        unsafe {
            if prev.is_some() || force {
                lm.removeTemporaryAttribute_forCharacterRange(NSForegroundColorAttributeName, NSRange::new(0, len));
            }
            if let (Some(q), Some(s)) = (next, &style) {
                let color = s.text.ns(scheme);
                let start = q.start.min(len);
                lm.addTemporaryAttribute_value_forCharacterRange(NSForegroundColorAttributeName, color.as_ref(), NSRange::new(start, q.len.min(len - start)));
            }
        }
        if prev != next {
            self.setNeedsDisplay(true);
        }
    }

    /// Rounded fill behind the styled query word: one rect per line fragment it spans, the field
    /// font's ascent + descent tall around the baseline, `padding_h` wider on each side.
    fn draw_query_fill(&self) {
        let Some(q) = self.ivars().query.get() else { return };
        let Some(style) = self.ivars().cfg.borrow().query_style.clone() else { return };
        // SAFETY: plain getters.
        let (Some(lm), Some(container)) = (unsafe { self.layoutManager() }, unsafe { self.textContainer() }) else { return };
        let Some(storage) = self.storage() else { return };
        let len = storage.length();
        if q.start + q.len > len {
            return;
        }
        // SAFETY: character range inside the storage; null actual range.
        let glyphs = unsafe { lm.glyphRangeForCharacterRange_actualCharacterRange(NSRange::new(q.start, q.len), std::ptr::null_mut()) };
        let font = self.font();
        let (asc, desc) = (font.ascender(), -font.descender());
        let origin = self.textContainerOrigin();
        let scheme = self.ivars().cfg.borrow().cx.scheme();
        style.fill.ns(scheme).setFill();
        let end = glyphs.location + glyphs.length;
        let mut g = glyphs.location;
        while g < end {
            let mut line = NSRange::new(0, 0);
            // SAFETY: valid glyph index and out pointer.
            let frag = unsafe { lm.lineFragmentRectForGlyphAtIndex_effectiveRange(g, &mut line) };
            let sub_end = end.min(line.location + line.length).max(g + 1);
            let r = lm.boundingRectForGlyphRange_inTextContainer(NSRange::new(g, sub_end - g), &container);
            let baseline = origin.y + frag.origin.y + lm.locationForGlyphAtIndex(g).y;
            let rect = NSRect::new(
                NSPoint::new(origin.x + r.origin.x - style.padding_h, baseline - asc),
                NSSize::new(r.size.width + 2.0 * style.padding_h, asc + desc),
            );
            let radius = style.corner_radius.min(rect.size.height / 2.0).min(rect.size.width / 2.0);
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
            g = sub_end;
        }
    }

    /// Binding/env → storage. Skipped while IME text is marked.
    fn sync(&self) {
        if self.hasMarkedText() {
            return;
        }
        let cfg = self.ivars().cfg.borrow().clone();
        let value = cfg.value.as_ref().map(|b| b.get()).unwrap_or_default();
        let color = cfg.cx.foreground().resolve(cfg.cx.scheme());
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (_, t) in &value.tokens {
            cfg.style(t).hash(&mut h);
        }
        let applied = Applied { font: cfg.font.clone(), color, styles: h.finish() };
        let style_changed = self.ivars().applied.borrow().as_ref() != Some(&applied);
        let value_changed = *self.ivars().last.borrow() != value;
        if style_changed {
            let font = field_ns_font(cfg.font.as_ref());
            *self.ivars().ns_font.borrow_mut() = Some(font.clone());
            self.setFont(Some(&font));
            let attrs = text_attributes(&font, &cfg.cx.foreground().ns(cfg.cx.scheme()));
            // SAFETY: typing attributes dictionary of string keys.
            unsafe { self.setTypingAttributes(&attrs) };
            *self.ivars().applied.borrow_mut() = Some(applied);
        }
        if !(style_changed || value_changed) {
            return;
        }
        let Some(storage) = self.storage() else { return };
        let sel = self.selectedRange();
        let a = self.value_string(&value);
        storage.setAttributedString(&a);
        let len = storage.length();
        if value_changed {
            // An external set (send → clear, ↑ → edit last): caret at the end, history reset
            // (stale undo ranges must never apply to the new text).
            self.setSelectedRange(NSRange::new(len, 0));
            self.ivars().undo.removeAllActions();
            *self.ivars().last.borrow_mut() = value;
        } else {
            self.setSelectedRange(NSRange::new(sel.location.min(len), sel.length.min(len - sel.location.min(len))));
        }
        // The rebuilt storage dropped the temporary attributes.
        self.update_query(true);
        self.setNeedsDisplay(true);
    }

    fn caret_rect(&self) -> Option<Rect> {
        let sel = self.selectedRange();
        self.range_rect(NSRange::new(sel.location + sel.length, 0))
    }

    /// First line rect of `range` in the outermost host's coordinates, whole-point line box.
    fn range_rect(&self, range: NSRange) -> Option<Rect> {
        let window = self.window()?;
        // SAFETY: NSTextInputClient on NSTextView; null actual range.
        let screen = unsafe { self.firstRectForCharacterRange_actualRange(range, std::ptr::null_mut()) };
        let in_window = window.convertRectFromScreen(screen);
        let root = host_root(self)?;
        let r = root.convertRect_fromView(in_window, None);
        // Whole-point line box (TextKit 1 makes the last line of a leading font shorter).
        let top = r.origin.y.floor();
        let bottom = (((r.origin.y + r.size.height) * 1.0e6).round() / 1.0e6).ceil();
        Some(Rect::new(r.origin.x, top, r.size.width, bottom - top))
    }

    fn text_before_caret(&self) -> String {
        let Some(storage) = self.storage() else { return String::new() };
        let sel = self.selectedRange();
        let s = storage.string().to_string();
        let mut out = String::new();
        let mut u = 0;
        for c in s.chars() {
            if u >= sel.location {
                break;
            }
            out.push(c);
            u += c.len_utf16();
        }
        out
    }

    /// UTF-16 length of the last `chars` characters before the caret.
    fn utf16_before_caret(&self, chars: usize) -> usize {
        self.text_before_caret().chars().rev().take(chars).map(char::len_utf16).sum()
    }
}

static STORAGE_KEY: u8 = 0;

/// The outermost kit-ui host view above `v` (host coordinates for popovers).
fn host_root(v: &NSView) -> Option<Retained<NSView>> {
    let mut found = None;
    // SAFETY: plain getter; the view hierarchy is only touched on the main thread.
    let mut cur = unsafe { v.superview() };
    while let Some(s) = cur {
        if s.class().name().to_bytes() == b"KitUIHostView" {
            found = Some(s.clone());
        }
        // SAFETY: as above.
        cur = unsafe { s.superview() };
    }
    found
}

fn value_to_json(v: &ComposerValue) -> String {
    let tokens: Vec<serde_json::Value> = v
        .tokens
        .iter()
        .map(|(r, t)| serde_json::json!({ "start": r.start, "end": r.end, "id": t.id, "label": t.label, "kind": t.kind }))
        .collect();
    serde_json::json!({ "text": v.text, "tokens": tokens }).to_string()
}

fn value_from_json(s: &str) -> Option<ComposerValue> {
    let j: serde_json::Value = serde_json::from_str(s).ok()?;
    let text = j.get("text")?.as_str()?.to_string();
    let mut tokens = Vec::new();
    for t in j.get("tokens")?.as_array()? {
        let n = |k: &str| t.get(k).and_then(|v| v.as_u64()).map(|v| v as usize);
        let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        tokens.push((n("start")?..n("end")?, Token { id: s("id"), label: s("label"), kind: s("kind") }));
    }
    Some(ComposerValue { text, tokens })
}

// ---------------------------------------------------------------- host view

define_class!(
    /// Flipped host: the scroll view at x −2, width +4; the editor fills at least the visible height.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIComposerHost"]
    pub struct ComposerHost;

    impl ComposerHost {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, _old: NSSize) {
            contain("ComposerHost.resizeSubviewsWithOldSize", || self.layout_editor());
        }
    }
);

impl ComposerHost {
    fn scroll(&self) -> Option<Retained<NSScrollView>> {
        self.subviews().firstObject()?.downcast::<NSScrollView>().ok()
    }

    fn text_view(&self) -> Option<Retained<ComposerTextView>> {
        self.scroll()?.documentView()?.downcast::<ComposerTextView>().ok()
    }

    fn layout_editor(&self) {
        let (Some(scroll), Some(tv)) = (self.scroll(), self.text_view()) else { return };
        let b = self.bounds().size;
        let w = b.width + 2.0 * COMPOSER_INSET_X;
        scroll.setFrame(NSRect::new(NSPoint::new(-COMPOSER_INSET_X, 0.0), NSSize::new(w, b.height)));
        tv.setMinSize(NSSize::new(0.0, b.height));
        tv.setFrameSize(NSSize::new(w, tv.frame().size.height.max(b.height)));
        tv.sizeToFit();
        tv.settle_scroll(tv.is_first_responder());
    }
}

// ---------------------------------------------------------------- spec + public builder

struct ComposerSpec {
    value: Binding<ComposerValue>,
    placeholder: Rc<str>,
    placeholder_color: Option<Color>,
    caret_color: Option<Color>,
    lines: RangeInclusive<usize>,
    on_key: Option<ComposerKeyFn>,
    on_escape: Option<Rc<dyn Fn()>>,
    return_key: ReturnKey,
    token_style: Option<TokenStyleFn>,
    query_style: Option<QueryStyle>,
    controller: Option<ComposerController>,
}

fn host_of(view: &NSView) -> Option<&ComposerHost> {
    let any: &AnyObject = view.as_ref();
    any.downcast_ref::<ComposerHost>()
}

impl NativeSpec for ComposerSpec {
    fn kind(&self) -> &'static str {
        "kit.composer"
    }

    fn make(&self, cx: &NativeCx) -> Retained<NSView> {
        let mtm = mtm();
        // SAFETY: NSView's designated initializer.
        let host: Retained<ComposerHost> = unsafe { msg_send![ComposerHost::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), NSRect::ZERO);
        scroll.setHasVerticalScroller(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setDrawsBackground(false);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        scroll.setHorizontalScrollElasticity(NSScrollElasticity::None);
        let tv = ComposerTextView::new();
        scroll.setDocumentView(Some(&tv));
        host.addSubview(&scroll);
        let host: Retained<NSView> = Retained::into_super(host);
        self.update(&host, cx);
        host
    }

    fn update(&self, view: &NSView, cx: &NativeCx) {
        let Some(host) = host_of(view) else { return };
        let Some(tv) = host.text_view() else { return };
        *tv.ivars().cfg.borrow_mut() = Config {
            value: Some(self.value.clone()),
            cx: cx.clone(),
            on_key: self.on_key.clone(),
            on_escape: self.on_escape.clone(),
            return_key: self.return_key,
            placeholder: self.placeholder.clone(),
            placeholder_color: self.placeholder_color,
            token_style: self.token_style.clone(),
            query_style: self.query_style.clone(),
            font: cx.env.as_ref().and_then(|e| e.font.clone()),
        };
        if let Some(c) = &self.controller {
            c.attach(&tv);
        }
        tv.sync();
        tv.update_query(false);
        let scheme = cx.scheme();
        let caret = self.caret_color.map(|c| c.ns(scheme)).unwrap_or_else(NSColor::controlAccentColor);
        tv.setInsertionPointColor(Some(&caret));
        if tv.isEditable() != cx.enabled {
            tv.setEditable(cx.enabled);
            tv.setSelectable(cx.enabled);
        }
        let Some(window) = view.window() else { return };
        let is_first = tv.is_first_responder();
        if !cx.enabled && is_first {
            window.makeFirstResponder(None);
            return;
        }
        // `.focused = true` only in the key window (never activates the app or takes key — see
        // text_field.rs); pending until `windowDidBecomeKey:` re-renders.
        if let Some(focused) = &cx.focused {
            if focused.get() && !is_first && window.isKeyWindow() && cx.enabled {
                window.makeFirstResponder(Some(&tv));
            } else if !focused.get() && is_first {
                window.makeFirstResponder(None);
            }
        }
    }

    fn size_that_fits(&self, p: Proposal, env: &Env) -> Size {
        let value = self.value.get();
        let font = env.font.as_ref();
        let w = match p.width {
            Some(w) if w.is_finite() => w,
            _ => {
                let ns = field_ns_font(font);
                plain_attributed(&self.placeholder, &ns, &NSColor::textColor()).size().width.ceil()
            }
        };
        let style = self.token_style.as_ref().map(|f| &**f as &dyn Fn(&Token) -> TokenStyle);
        Size::new(w, composer_height(&value, font, w, self.lines.clone(), style))
    }

    fn unmount(&self, view: &NSView) {
        if let Some(tv) = host_of(view).and_then(|h| h.text_view()) {
            *tv.ivars().cfg.borrow_mut() = Config::default();
            if let Some(c) = &self.controller {
                c.detach(&tv);
            }
        }
    }
}

/// Imperative access to a mounted [`ComposerField`] (popover anchoring, mention insertion).
/// Create once per field (`scope.retained(ComposerController::new)`), pass with `.controller(..)`.
#[derive(Clone, Default)]
pub struct ComposerController {
    view: Rc<RefCell<Weak<ComposerTextView>>>,
}

impl ComposerController {
    pub fn new() -> ComposerController {
        ComposerController::default()
    }

    fn attach(&self, tv: &ComposerTextView) {
        *self.view.borrow_mut() = Weak::from(tv);
    }

    fn detach(&self, tv: &ComposerTextView) {
        let same = self.view.borrow().load().is_some_and(|v| std::ptr::eq(&*v, tv));
        if same {
            *self.view.borrow_mut() = Weak::default();
        }
    }

    fn tv(&self) -> Option<Retained<ComposerTextView>> {
        self.view.borrow().load()
    }

    /// The mounted editor (tests, advanced use).
    pub fn text_view(&self) -> Option<Retained<NSTextView>> {
        self.tv().map(Retained::into_super)
    }

    /// Inserts a pill at the selection (replacing it); one undoable edit.
    pub fn insert_token(&self, token: Token) -> bool {
        self.tv().is_some_and(|tv| {
            let a = tv.token_string(&token);
            tv.replace(tv.selectedRange(), &a)
        })
    }

    /// Replaces the `chars` characters before the caret (the typed `@que`) with a pill.
    pub fn replace_before_caret(&self, chars: usize, token: Token) -> bool {
        self.tv().is_some_and(|tv| {
            let sel = tv.selectedRange();
            let n = tv.utf16_before_caret(chars);
            let a = tv.token_string(&token);
            tv.replace(NSRange::new(sel.location - n, n + sel.length), &a)
        })
    }

    /// Inserts plain text at the selection (replacing it); one undoable edit.
    pub fn insert_text(&self, s: &str) -> bool {
        self.tv().is_some_and(|tv| tv.insert_plain(s))
    }

    /// Displayed text before the caret (pills as U+FFFC).
    pub fn text_before_caret(&self) -> Option<String> {
        self.tv().map(|tv| tv.text_before_caret())
    }

    /// The word being typed after `trigger` (`'@'`, `'/'`) at the caret — see [`query_at_end`].
    pub fn query_before_caret(&self, trigger: char) -> Option<String> {
        let before = self.text_before_caret()?;
        query_at_end(&before, trigger).map(str::to_string)
    }

    /// Caret rectangle in the outermost kit-ui host view's coordinates (flipped, points).
    pub fn caret_rect(&self) -> Option<Rect> {
        self.tv().and_then(|tv| tv.caret_rect())
    }

    /// Rectangle of the `trigger` word being typed at the caret (`@pla`, trigger included; first
    /// line if it wraps), same coordinates as [`Self::caret_rect`]: a popover anchored at the
    /// trigger stays put whether the word was typed key by key or inserted at once.
    pub fn query_rect(&self, trigger: char) -> Option<Rect> {
        let tv = self.tv()?;
        let range = tv.query_range(trigger)?;
        tv.range_rect(range)
    }

    /// UTF-16 range of the query word currently styled by `.query_style` (tests, probes).
    pub fn styled_query(&self) -> Option<Range<usize>> {
        self.tv().and_then(|tv| tv.ivars().query.get()).map(|q| q.start..q.start + q.len)
    }

    /// IME composition in progress (`hasMarkedText`).
    pub fn is_composing(&self) -> bool {
        self.tv().is_some_and(|tv| tv.hasMarkedText())
    }

    /// The editor is its window's first responder.
    pub fn is_focused(&self) -> bool {
        self.tv().is_some_and(|tv| tv.is_first_responder())
    }

    /// Copies the selection (labels as text + the tokens) to `pb` (⌘C uses the general one).
    pub fn copy_selection_to(&self, pb: &NSPasteboard) {
        if let Some(tv) = self.tv() {
            tv.copy_to(pb);
        }
    }

    /// Pastes from `pb` at the selection (⌘V uses the general one): tokens restored when copied
    /// from a composer, else plain text.
    pub fn paste_from(&self, pb: &NSPasteboard) {
        if let Some(tv) = self.tv() {
            tv.paste_from(pb);
        }
    }
}

/// SwiftUI `TextField(placeholder, text:, axis: .vertical).textFieldStyle(.plain).lineLimit(1...8)`
/// with atomic token pills. `.on_submit`, `.focused`, `.disabled`, `.font`, `.foreground` are the
/// usual modifiers.
pub struct ComposerField {
    spec: ComposerSpec,
}

impl ComposerField {
    pub fn new(value: Binding<ComposerValue>) -> ComposerField {
        ComposerField {
            spec: ComposerSpec {
                value,
                placeholder: Rc::from(""),
                placeholder_color: None,
                caret_color: None,
                lines: DEFAULT_LINE_LIMIT,
                on_key: None,
                on_escape: None,
                return_key: ReturnKey::SwiftUI,
                token_style: None,
                query_style: None,
                controller: None,
            },
        }
    }

    /// Plain-text composer (pills inserted into it are flattened to their labels).
    pub fn plain(text: Binding<String>) -> ComposerField {
        ComposerField::new(text.map(ComposerValue::plain, |v| v.text))
    }

    /// Placeholder in the field font, `NSColor.placeholderTextColor` unless `placeholder_color`.
    pub fn placeholder(mut self, s: &str) -> ComposerField {
        self.spec.placeholder = Rc::from(s);
        self
    }
    pub fn placeholder_color(mut self, c: Color) -> ComposerField {
        self.spec.placeholder_color = Some(c);
        self
    }
    /// Insertion point colour (default `NSColor.controlAccentColor`, like SwiftUI's field editor).
    pub fn caret_color(mut self, c: Color) -> ComposerField {
        self.spec.caret_color = Some(c);
        self
    }
    /// `.lineLimit(lo...hi)`: grows from `lo` to `hi` lines, then scrolls (default 1...8).
    pub fn line_limit(mut self, lines: RangeInclusive<usize>) -> ComposerField {
        self.spec.lines = lines;
        self
    }
    /// Sees every keyDown first (not while IME text is marked); `Handled` swallows it.
    pub fn on_key(mut self, f: impl Fn(&KeyEvent) -> KeyPressResult + 'static) -> ComposerField {
        self.spec.on_key = Some(Rc::new(f));
        self
    }
    /// Esc (after `on_key` / `.on_key_press(Key::Escape)`); Esc never does anything else.
    pub fn on_escape(mut self, f: impl Fn() + 'static) -> ComposerField {
        self.spec.on_escape = Some(Rc::new(f));
        self
    }
    pub fn return_key(mut self, r: ReturnKey) -> ComposerField {
        self.spec.return_key = r;
        self
    }
    pub fn token_style(mut self, f: impl Fn(&Token) -> TokenStyle + 'static) -> ComposerField {
        self.spec.token_style = Some(Rc::new(f));
        self
    }
    /// Styles the `trigger` word being typed at the caret (see [`QueryStyle`]); `None` = off.
    pub fn query_style(mut self, style: Option<QueryStyle>) -> ComposerField {
        self.spec.query_style = style;
        self
    }
    pub fn controller(mut self, c: &ComposerController) -> ComposerField {
        self.spec.controller = Some(c.clone());
        self
    }
}

impl IntoView for ComposerField {
    fn into_view(self) -> View {
        NativeView::new(Rc::new(self.spec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_skip_invalid_tokens() {
        let mut v = ComposerValue::plain("see ");
        v.push_token(Token::new("n1", "План", "note"));
        v.push_text(" now");
        assert_eq!(v.text, "see План now");
        assert_eq!(v.tokens[0].0, 4..12);
        let segs = v.segments();
        assert_eq!(segs.len(), 3);
        let mut bad = v.clone();
        bad.tokens.push((5..6, Token::new("x", "x", "tag"))); // overlaps, not a char boundary
        assert_eq!(bad.segments().len(), 3);
    }

    #[test]
    fn query_detection() {
        assert_eq!(query_at_end("hi @pla", '@'), Some("pla"));
        assert_eq!(query_at_end("@", '@'), Some(""));
        assert_eq!(query_at_end("mail@x", '@'), None);
        assert_eq!(query_at_end("a\n/cmd", '/'), Some("cmd"));
        assert_eq!(query_at_end("x \u{FFFC}@q", '@'), Some("q"));
        assert_eq!(query_at_end("x \u{FFFC} @q", '@'), Some("q"));
        assert_eq!(query_at_end("@a b", '@'), None);
    }

    #[test]
    fn json_round_trip() {
        let mut v = ComposerValue::plain("a ");
        v.push_token(Token::new("id", "Note \"1\"", "note"));
        assert_eq!(value_from_json(&value_to_json(&v)), Some(v));
    }
}
