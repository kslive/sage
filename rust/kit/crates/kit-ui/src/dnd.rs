//! Drag and drop between views (SwiftUI `.onDrag` / `.onDrop(of:isTargeted:perform:)`): payload
//! types, pasteboard encoding and the hook that lets `testing::events` run a drag without a
//! window-server session. The AppKit side (`NSDraggingSource` / `NSDraggingDestination`) lives on
//! the host view (`host.rs`): `.drag_source` starts `beginDraggingSessionWithItems:event:source:`
//! from the host view, `.on_drop` registers the host view for the target types and hit-tests the
//! drop location to the innermost accepting target.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::Message;
use objc2_app_kit::{NSDragOperation, NSDraggingContext, NSImage, NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSView};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::geometry::Point;

/// Pasteboard type of app objects (`DragItem::object`, e.g. vault-relative note paths). Other
/// applications ignore it.
pub const OBJECT_TYPE: &str = "dev.kit.ui.object";

/// Minimum pointer travel (pt, Euclidean) before a `.drag_source` starts a session. SwiftUI's
/// `.onDrag` source cannot be driven offscreen to measure it (PORTING_NOTES "Drag and drop").
pub(crate) const SOURCE_MIN_DISTANCE: f64 = 4.0;

/// What a drop target accepts (`onDrop(of: [UTType])`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropType {
    /// `public.file-url` (Finder files, `DragItem::file`).
    FileUrl,
    /// [`OBJECT_TYPE`] (`DragItem::object`; drags from this app only).
    Object,
    /// `public.utf8-plain-text`.
    Text,
}

impl DropType {
    pub(crate) fn bit(self) -> u8 {
        match self {
            DropType::FileUrl => 1,
            DropType::Object => 2,
            DropType::Text => 4,
        }
    }

    fn pasteboard_type(self) -> Retained<NSString> {
        match self {
            // SAFETY: AppKit pasteboard type constants.
            DropType::FileUrl => unsafe { NSPasteboardTypeFileURL }.retain(),
            DropType::Object => NSString::from_str(OBJECT_TYPE),
            DropType::Text => unsafe { NSPasteboardTypeString }.retain(),
        }
    }

    const ALL: [DropType; 3] = [DropType::FileUrl, DropType::Object, DropType::Text];
}

/// Bit set of [`DropType`]s.
pub(crate) fn mask_of(types: &[DropType]) -> u8 {
    types.iter().fold(0, |m, t| m | t.bit())
}

/// One dragged thing: one `NSPasteboardItem` with every representation that is set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragItem {
    pub file: Option<PathBuf>,
    pub object: Option<String>,
    pub text: Option<String>,
}

impl DragItem {
    pub fn file(path: impl Into<PathBuf>) -> DragItem {
        DragItem { file: Some(path.into()), ..DragItem::default() }
    }
    pub fn object(id: impl Into<String>) -> DragItem {
        DragItem { object: Some(id.into()), ..DragItem::default() }
    }
    pub fn text(s: impl Into<String>) -> DragItem {
        DragItem { text: Some(s.into()), ..DragItem::default() }
    }
    pub fn with_file(mut self, path: impl Into<PathBuf>) -> DragItem {
        self.file = Some(path.into());
        self
    }
    pub fn with_object(mut self, id: impl Into<String>) -> DragItem {
        self.object = Some(id.into());
        self
    }
    pub fn with_text(mut self, s: impl Into<String>) -> DragItem {
        self.text = Some(s.into());
        self
    }
    fn mask(&self) -> u8 {
        let bit = |set: bool, t: DropType| if set { t.bit() } else { 0 };
        bit(self.file.is_some(), DropType::FileUrl) | bit(self.object.is_some(), DropType::Object) | bit(self.text.is_some(), DropType::Text)
    }
}

/// What a `.drag_source` hands to the pasteboard / a drop target receives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragPayload {
    pub items: Vec<DragItem>,
}

impl DragPayload {
    pub fn new(items: Vec<DragItem>) -> DragPayload {
        DragPayload { items }
    }
    pub fn single(item: DragItem) -> DragPayload {
        DragPayload { items: vec![item] }
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn files(&self) -> Vec<&Path> {
        self.items.iter().filter_map(|i| i.file.as_deref()).collect()
    }
    pub fn objects(&self) -> Vec<&str> {
        self.items.iter().filter_map(|i| i.object.as_deref()).collect()
    }
    pub fn texts(&self) -> Vec<&str> {
        self.items.iter().filter_map(|i| i.text.as_deref()).collect()
    }
}

/// What an `.on_drop` handler receives (SwiftUI `perform: (providers, location)`).
#[derive(Clone, Debug, PartialEq)]
pub struct DropInfo {
    /// Drop point in the target view's own coordinates (origin top-left).
    pub location: Point,
    pub payload: DragPayload,
}

// ---------------------------------------------------------------- pasteboard

/// One `NSPasteboardItem` per [`DragItem`].
pub(crate) fn pasteboard_items(p: &DragPayload) -> Vec<Retained<NSPasteboardItem>> {
    p.items
        .iter()
        .filter(|i| i.mask() != 0)
        .map(|i| {
            let item = NSPasteboardItem::new();
            if let Some(f) = &i.file {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&f.to_string_lossy()));
                if let Some(s) = url.absoluteString() {
                    item.setString_forType(&s, &DropType::FileUrl.pasteboard_type());
                }
            }
            if let Some(o) = &i.object {
                item.setString_forType(&NSString::from_str(o), &DropType::Object.pasteboard_type());
            }
            if let Some(t) = &i.text {
                item.setString_forType(&NSString::from_str(t), &DropType::Text.pasteboard_type());
            }
            item
        })
        .collect()
}

/// Kinds present on a dragging pasteboard.
pub(crate) fn available_mask(pb: &NSPasteboard) -> u8 {
    let Some(types) = pb.types() else { return 0 };
    let mut m = 0;
    for t in DropType::ALL {
        let want = t.pasteboard_type();
        if types.iter().any(|x| x.isEqualToString(&want)) {
            m |= t.bit();
        }
    }
    m
}

/// Reads every pasteboard item back (Finder drags: one `public.file-url` per file).
pub(crate) fn read_payload(pb: &NSPasteboard) -> DragPayload {
    let Some(items) = pb.pasteboardItems() else { return DragPayload::default() };
    let (file_t, obj_t, text_t) = (DropType::FileUrl.pasteboard_type(), DropType::Object.pasteboard_type(), DropType::Text.pasteboard_type());
    let items = items
        .iter()
        .map(|it| DragItem {
            file: it.stringForType(&file_t).and_then(|s| NSURL::URLWithString(&s)).filter(|u| u.isFileURL()).and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())),
            object: it.stringForType(&obj_t).map(|s| s.to_string()),
            text: it.stringForType(&text_t).map(|s| s.to_string()),
        })
        .filter(|i| i.mask() != 0)
        .collect();
    DragPayload { items }
}

/// Pasteboard types to register a host view for.
pub(crate) fn registered_types(mask: u8) -> Retained<NSArray<NSString>> {
    let v: Vec<Retained<NSString>> = DropType::ALL.iter().filter(|t| mask & t.bit() != 0).map(|t| t.pasteboard_type()).collect();
    NSArray::from_retained_slice(&v)
}

/// Operations a kit drag source allows: copy outside the app (Finder copies a dragged file, never
/// moves a user's document); copy, link and generic inside it.
pub(crate) fn source_mask(context: NSDraggingContext) -> NSDragOperation {
    if context == NSDraggingContext::WithinApplication { NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic } else { NSDragOperation::Copy }
}

// ---------------------------------------------------------------- synthesized sessions (tests)

/// A drag a `.drag_source` started while `testing::events` was dispatching: no window-server
/// session — the driver routes it to drop targets itself.
pub(crate) struct SynthSession {
    pub pasteboard: Retained<NSPasteboard>,
    pub source: Retained<NSView>,
    pub image: Option<Retained<NSImage>>,
}

thread_local! {
    static SYNTH: RefCell<Option<SynthSession>> = const { RefCell::new(None) };
}

pub(crate) fn begin_synth(s: SynthSession) {
    let old = SYNTH.with(|c| c.borrow_mut().replace(s));
    if let Some(o) = old {
        crate::dnd::release_pasteboard(&o.pasteboard);
    }
}

/// `-[NSPasteboard releaseGlobally]` (not in objc2-app-kit): frees a uniquely named pasteboard.
pub(crate) fn release_pasteboard(pb: &NSPasteboard) {
    // SAFETY: plain NSPasteboard method without arguments.
    let _: () = unsafe { objc2::msg_send![pb, releaseGlobally] };
}

pub(crate) fn take_synth() -> Option<SynthSession> {
    SYNTH.with(|c| c.borrow_mut().take())
}
