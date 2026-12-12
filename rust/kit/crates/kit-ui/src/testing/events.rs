//! Synthesized input for offscreen windows (a `TestWindow`, or an app window parked with
//! `testing::park`): mouse, wheel, keys, text, focus and drag and drop, delivered the way a key
//! window would get them — without activation, without `NSApp.sendEvent:` (which drops mouse
//! events of off-screen windows and would run real main-menu key equivalents) and without a
//! window-server drag session.
//!
//! Routing:
//! * mouse: `hitTest:` inside the content view, then the hit view's `mouseDown:`; drags and the up
//!   go to the view that took the down (AppKit's implicit grab). Only kit-ui host views are
//!   clicked: right clicks, ⌃-clicks and native controls (menus, text fields — their tracking
//!   loops / input-source indicator) are refused with a panic.
//! * wheel: `scrollWheel:` to the hit view (the responder chain reaches the `NSScrollView`), as a
//!   sequence of unphased pixel deltas. The driver reuses an immutable event for identical
//!   samples. Each delivery still hit-tests and dispatches through the real responder chain.
//! * keys: kit-ui local key monitors (`KeyMonitor`, `.keyboard_shortcut`) in AppKit's order
//!   (registration order; a swallowing monitor stops the rest — keymonitor-probe), then the first
//!   responder chain's first `keyDown:` implementation below the window. Never the main menu, never
//!   `NSWindow.keyDown:` (it beeps), and ⌘/⌃ keys never reach `keyDown:` (a text view beeps on
//!   unknown commands) — only the monitors.
//! * During every dispatch the window stands in for the key window (`events::key_window`,
//!   `.keyboard_shortcut`, `first_responder_is_text`) and `events::current_modifiers` reports
//!   the event's modifiers.
//!
//! Coordinates: the window's content view, origin top-left (= `Host` probe coordinates when the
//! host fills the content view).

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSDragOperation, NSDraggingContext, NSDraggingFormation, NSDraggingInfo, NSDraggingItem, NSDraggingItemEnumerationOptions,
    NSPasteboardReadingOptionKey, NSSpringLoadingHighlight, NSEvent, NSEventModifierFlags, NSEventType, NSImage,
    NSPasteboard, NSPasteboardWriting, NSResponder, NSScrollView, NSText, NSTextField, NSTextView, NSView, NSWindow,
};
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
use objc2_foundation::{NSArray, NSDictionary, NSPoint, NSProcessInfo, NSString, NSURL};

use crate::dnd::{DragPayload, SynthSession};
use crate::events::{driving, Key, KeyEquivalent, KeyEvent, Modifiers};
use crate::geometry::{Point, Size};

/// What happened to the last drag that started a `.drag_source` session or carried an external
/// payload ([`Driver::last_drag`]).
#[derive(Clone, Debug, PartialEq)]
pub struct DragReport {
    /// The payload as a drop target reads it back from the dragging pasteboard.
    pub payload: DragPayload,
    /// Size (pt) of the drag image (`None`: no image — external payloads).
    pub image_size: Option<Size>,
    /// Class of the view the session ended over (`None`: no destination accepted it).
    pub destination: Option<String>,
    /// `performDragOperation:`'s answer (`false` when nothing accepted the drop).
    pub dropped: bool,
}

/// A drag in flight under the driver (from a `.drag_source` or [`Driver::drag_payload_to`]).
struct Session {
    info: Retained<TestDraggingInfo>,
    image_size: Option<Size>,
    /// Current destination and the operation it answered.
    dest: Option<(Retained<NSView>, NSDragOperation)>,
}

/// Drives one offscreen window. Cheap; keeps the mouse grab and a drag session between calls.
pub struct Driver {
    window: Retained<NSWindow>,
    /// The view that took the last mouse down (receives drags and the up).
    tracking: RefCell<Option<Retained<NSView>>>,
    clock: Cell<f64>,
    session: RefCell<Option<Session>>,
    last_drag: RefCell<Option<DragReport>>,
    wheel: RefCell<Option<(Point, f64, f64, Retained<NSEvent>)>>,
}

impl Driver {
    pub fn new(window: &NSWindow) -> Driver {
        Driver {
            window: window.retain(),
            tracking: RefCell::new(None),
            clock: Cell::new(NSProcessInfo::processInfo().systemUptime()),
            session: RefCell::new(None),
            last_drag: RefCell::new(None),
            wheel: RefCell::new(None),
        }
    }

    pub fn window(&self) -> &NSWindow {
        &self.window
    }

    /// Monotonic event timestamps, 20 ms apart (no implicit double clicks: the click count is
    /// explicit).
    fn tick(&self) -> f64 {
        let t = self.clock.get().max(NSProcessInfo::processInfo().systemUptime()) + 0.02;
        self.clock.set(t);
        t
    }

    /// Window base coordinates of content-view point `p` (origin top-left).
    fn window_point(&self, p: Point) -> NSPoint {
        let Some(content) = self.window.contentView() else { return NSPoint::new(p.x, p.y) };
        let local = if content.isFlipped() { NSPoint::new(p.x, p.y) } else { NSPoint::new(p.x, content.bounds().size.height - p.y) };
        content.convertPoint_toView(local, None)
    }

    /// The view a click at window point `loc` reaches inside the content view.
    fn hit(&self, loc: NSPoint) -> Option<Retained<NSView>> {
        let content = self.window.contentView()?;
        // SAFETY: plain getter on the main thread.
        let sup = unsafe { content.superview() };
        let local = sup.as_ref().map(|s| s.convertPoint_fromView(loc, None)).unwrap_or(loc);
        content.hitTest(local)
    }

    fn host_hit(&self, loc: NSPoint) -> Option<Retained<NSView>> {
        let v = self.hit(loc)?;
        let class = v.class().name().to_string_lossy().into_owned();
        assert!(class == "KitUIHostView", "testing::events refuses to click a native control ({class}): it could open a real menu or focus a field");
        Some(v)
    }

    /// The innermost kit-ui host view whose bounds contain window point `loc` (the hit view's
    /// nearest host ancestor; the content view over empty space).
    fn tracking_host(&self, loc: NSPoint) -> Option<Retained<NSView>> {
        let is_host = |v: &NSView| v.class().name().to_bytes() == b"KitUIHostView";
        let mut v = self.hit(loc).or_else(|| self.window.contentView());
        while let Some(view) = v {
            if is_host(&view) {
                return Some(view);
            }
            // SAFETY: walking up a live hierarchy on the main thread.
            v = unsafe { view.superview() };
        }
        None
    }

    // ------------------------------------------------------------ mouse

    /// One left-button / move event of `kind` at `p` with modifier keys `m` and click count 1.
    pub fn mouse(&self, kind: NSEventType, p: Point, m: Modifiers) {
        self.mouse_event(kind, p, m, 1);
    }

    fn mouse_event(&self, kind: NSEventType, p: Point, m: Modifiers, clicks: isize) {
        assert!(
            matches!(kind, NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged | NSEventType::LeftMouseUp | NSEventType::MouseMoved),
            "testing::events delivers left-button and move events only ({kind:?} could open a context menu)"
        );
        assert!(!m.contains(Modifiers::CONTROL) || kind == NSEventType::MouseMoved, "testing::events refuses ⌃-clicks (they open a real context menu)");
        let loc = self.window_point(p);
        let pressure = if matches!(kind, NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged) { 1.0 } else { 0.0 };
        let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            loc,
            m.to_ns(),
            self.tick(),
            self.window.windowNumber(),
            None,
            0,
            clicks,
            pressure,
        )
        .expect("NSEvent mouseEventWithType");
        let _scope = driving(&self.window, m);
        if self.session.borrow().is_some() {
            match kind {
                NSEventType::LeftMouseDragged => self.session_move(loc),
                NSEventType::LeftMouseUp => self.session_end(loc),
                _ => {}
            }
            return;
        }
        match kind {
            NSEventType::LeftMouseDown => {
                let target = self.host_hit(loc);
                drop(self.tracking.replace(target.clone()));
                if let Some(t) = target {
                    t.mouseDown(&e);
                }
            }
            NSEventType::LeftMouseDragged => {
                let target = self.tracking.borrow().clone();
                if let Some(t) = target {
                    t.mouseDragged(&e);
                }
                // A `.drag_source` started a (synthesized) session: the rest of the gesture is
                // the session's, like AppKit's drag loop.
                if let Some(s) = crate::dnd::take_synth() {
                    drop(self.tracking.take());
                    self.session_begin(s, None);
                    self.session_move(loc);
                }
            }
            NSEventType::LeftMouseUp => {
                let target = self.tracking.take();
                if let Some(t) = target {
                    t.mouseUp(&e);
                }
            }
            _ => {
                // Like a tracking area (host views track `mouseMoved:` over their whole bounds):
                // the host view under the pointer, also over empty space and natives.
                if let Some(t) = self.tracking_host(loc) {
                    t.mouseMoved(&e);
                }
            }
        }
    }

    /// Left click at `p`.
    pub fn click(&self, p: Point) {
        self.click_with(p, Modifiers::NONE);
    }

    /// Left click with modifier keys held (⌘-click, ⇧-click; `events::current_modifiers` reports
    /// them inside the handlers).
    pub fn click_with(&self, p: Point, m: Modifiers) {
        self.mouse_event(NSEventType::LeftMouseDown, p, m, 1);
        self.mouse_event(NSEventType::LeftMouseUp, p, m, 1);
    }

    /// Double click: two clicks, the second with click count 2 (`.on_tap_count(2, …)`).
    pub fn double_click(&self, p: Point) {
        for n in 1..=2 {
            self.mouse_event(NSEventType::LeftMouseDown, p, Modifiers::NONE, n);
            self.mouse_event(NSEventType::LeftMouseUp, p, Modifiers::NONE, n);
        }
    }

    /// Pointer move to `p` (hover: `.on_hover`, `.cursor`).
    pub fn move_to(&self, p: Point) {
        self.mouse_event(NSEventType::MouseMoved, p, Modifiers::NONE, 1);
    }

    /// Left-button drag from `from` to `to` in `steps` equal moves (≥ 1), then the up at `to`
    /// (`DragGesture`, `.drag_source` → `.on_drop`).
    pub fn drag(&self, from: Point, to: Point, steps: usize) {
        self.drag_with(from, to, steps, Modifiers::NONE);
    }

    pub fn drag_with(&self, from: Point, to: Point, steps: usize, m: Modifiers) {
        let steps = steps.max(1);
        self.mouse_event(NSEventType::LeftMouseDown, from, m, 1);
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            self.mouse_event(NSEventType::LeftMouseDragged, Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t), m, 1);
        }
        self.mouse_event(NSEventType::LeftMouseUp, to, m, 1);
    }

    // ------------------------------------------------------------ wheel

    /// Precise (trackpad-like, pixel) wheel scroll over `p` by (`dx`, `dy`) points of content:
    /// positive `dy` reveals content further down (the document's visible origin grows), positive
    /// `dx` content to the right. Delivered as continuous wheel events of ≤ 10 pt to the hit view's
    /// `scrollWheel:` (the responder chain reaches the `NSScrollView`, which scrolls and clamps by
    /// itself; bounds observers, lazy rows and `ScrollProxy` see a real scroll). No gesture phases:
    /// AppKit's phased (elastic) scrolling runs on a display-link monitor that asserts for a window
    /// on no display. `false` when nothing scrollable is under `p`.
    pub fn scroll(&self, p: Point, dx: f64, dy: f64) -> bool {
        let loc = self.window_point(p);
        let Some(hit) = self.hit(loc) else { return false };
        let mut v = Some(hit.clone());
        let mut found = false;
        while let Some(view) = v {
            if view.isKindOfClass(NSScrollView::class()) {
                found = true;
                break;
            }
            // SAFETY: walking up a live hierarchy on the main thread.
            v = unsafe { view.superview() };
        }
        if !found {
            return false;
        }
        let _scope = driving(&self.window, Modifiers::NONE);
        let Some((n, event)) = self.wheel_event(p, dx, dy) else { return false };
        for _ in 0..n {
            hit.scrollWheel(&event);
        }
        true
    }

    /// Constructs the synthetic input without hit-testing, delivering a
    /// scroll, or rendering a frame. Benchmarks report the driver setup
    /// separately from the time the app spends responding to the event.
    pub fn prepare_scroll(&self, p: Point, dx: f64, dy: f64) -> bool {
        self.wheel_event(p, dx, dy).is_some()
    }

    fn wheel_event(&self, p: Point, dx: f64, dy: f64) -> Option<(usize, Retained<NSEvent>)> {
        let n = ((dx.abs().max(dy.abs()) / 10.0).ceil() as usize).max(1);
        // Only the synthetic input is reusable. Recreating it for each identical sample
        // would synchronously query WindowServer (SLSMainDisplayID) in the driver.
        // These events have no gesture phase or acceleration, and carry no key modifiers.
        let (sx, sy) = (dx / n as f64, dy / n as f64);
        let cached = self.wheel.borrow().as_ref()
            .filter(|(pos, x, y, _)| (*pos, *x, *y) == (p, sx, sy))
            .map(|(_, _, _, event)| event.clone());
        let event = if let Some(event) = cached {
            event
        } else {
            // Pixel deltas: content moves with the fingers (natural direction), i.e. a positive
            // wheel delta scrolls toward the top.
            let cg = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, (-sy).round() as i32, (-sx).round() as i32, 0)?;
            CGEvent::set_integer_value_field(Some(&cg), CGEventField::ScrollWheelEventIsContinuous, 1);
            CGEvent::set_double_value_field(Some(&cg), CGEventField::ScrollWheelEventPointDeltaAxis1, -sy);
            CGEvent::set_double_value_field(Some(&cg), CGEventField::ScrollWheelEventPointDeltaAxis2, -sx);
            CGEvent::set_double_value_field(Some(&cg), CGEventField::ScrollWheelEventFixedPtDeltaAxis1, -sy);
            CGEvent::set_double_value_field(Some(&cg), CGEventField::ScrollWheelEventFixedPtDeltaAxis2, -sx);
            let e = NSEvent::eventWithCGEvent(&cg)?;
            *self.wheel.borrow_mut() = Some((p, sx, sy, e.clone()));
            e
        };
        Some((n, event))
    }

    // ------------------------------------------------------------ keyboard

    /// Key press `k` with modifiers `m` (`'r'` + ⌘, `Key::Escape`, `Key::Return` + ⇧…): key down
    /// through the local key monitors, then the first responder's `keyDown:` (see the module
    /// docs), then key up. US-QWERTY key codes; a shifted character (`'R'`, `'?'`) implies ⇧.
    /// `true` when a monitor swallowed it or a responder's `keyDown:` received it.
    pub fn key(&self, k: impl Into<KeyEquivalent>, m: Modifiers) -> bool {
        let (chars, ignoring, code, m) = key_spec(k.into(), m);
        self.key_raw(&chars, &ignoring, code, m)
    }

    /// A key event with explicit characters and key code (other layouts: `key_raw("к", "к", 15,
    /// Modifiers::COMMAND)` = ⌘R on the Russian layout).
    pub fn key_raw(&self, characters: &str, chars_ignoring_modifiers: &str, key_code: u16, m: Modifiers) -> bool {
        let mut flags = m.to_ns();
        if characters.chars().next().is_some_and(|c| ('\u{F700}'..='\u{F8FF}').contains(&c)) {
            flags |= NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
        }
        let (s, si) = (NSString::from_str(characters), NSString::from_str(chars_ignoring_modifiers));
        let ev = |ty| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                ty,
                NSPoint::ZERO,
                flags,
                self.tick(),
                self.window.windowNumber(),
                None,
                &s,
                &si,
                false,
                key_code,
            )
            .expect("NSEvent keyEventWithType")
        };
        let (down, up) = (ev(NSEventType::KeyDown), ev(NSEventType::KeyUp));
        let _scope = driving(&self.window, m);
        if crate::events::run_local_monitors(&KeyEvent::from_ns(&down)) {
            return true;
        }
        if m.contains(Modifiers::COMMAND) || m.contains(Modifiers::CONTROL) {
            return false;
        }
        let Some(target) = self.key_responder() else { return false };
        target.keyDown(&down);
        target.keyUp(&up);
        true
    }

    /// The first object of the first responder chain (below the window) that implements
    /// `keyDown:` itself.
    fn key_responder(&self) -> Option<Retained<NSResponder>> {
        let base = NSResponder::class().instance_method(sel!(keyDown:)).map(|m| m.implementation() as usize);
        let view = NSView::class().instance_method(sel!(keyDown:)).map(|m| m.implementation() as usize);
        let mut r = self.window.firstResponder();
        while let Some(resp) = r {
            if resp.isKindOfClass(NSWindow::class()) {
                return None;
            }
            let imp = resp.class().instance_method(sel!(keyDown:)).map(|m| m.implementation() as usize);
            if imp != base && imp != view {
                return Some(resp);
            }
            // SAFETY: plain getter on the main thread.
            r = unsafe { resp.nextResponder() };
        }
        None
    }

    /// `insertText:` into the first responder (the field editor of a focused `TextField`, a text
    /// view) — what typing ends in, without the input method. `false` when the first responder is
    /// not text.
    pub fn type_text(&self, s: &str) -> bool {
        let Some(fr) = self.window.firstResponder() else { return false };
        if !fr.isKindOfClass(NSText::class()) {
            return false;
        }
        let _scope = driving(&self.window, Modifiers::NONE);
        let text = NSString::from_str(s);
        // SAFETY: NSText/NSTextView respond to `insertText:`.
        let _: () = unsafe { msg_send![&*fr, insertText: &*text] };
        true
    }

    // ------------------------------------------------------------ focus

    /// Makes the editable text field / text view at `p` first responder (`makeFirstResponder:`,
    /// never a click: a click on a field runs the control's tracking and, in a hidden app, the
    /// input-source indicator took key once). `true` when something editable took focus.
    pub fn focus_text_field_at(&self, p: Point) -> bool {
        let Some(hit) = self.hit(self.window_point(p)) else { return false };
        let mut v = Some(hit);
        while let Some(view) = v {
            let editable = if view.isKindOfClass(NSTextField::class()) {
                // SAFETY: NSTextField getter.
                unsafe { msg_send![&*view, isEditable] }
            } else if view.isKindOfClass(NSTextView::class()) {
                // SAFETY: NSTextView getter.
                unsafe { msg_send![&*view, isEditable] }
            } else {
                false
            };
            if editable {
                let _scope = driving(&self.window, Modifiers::NONE);
                return self.window.makeFirstResponder(Some(&view));
            }
            // SAFETY: walking up a live hierarchy on the main thread.
            v = unsafe { view.superview() };
        }
        false
    }

    /// Ends editing: the window becomes its own first responder.
    pub fn resign_focus(&self) -> bool {
        let _scope = driving(&self.window, Modifiers::NONE);
        self.window.makeFirstResponder(None)
    }

    /// Class name of the window's first responder (`"NSTextView"` = a field editor / text view).
    pub fn first_responder_class(&self) -> Option<String> {
        self.window.firstResponder().map(|r| r.class().name().to_string_lossy().into_owned())
    }

    /// Class name of the view a click at `p` reaches.
    pub fn hit_class_at(&self, p: Point) -> Option<String> {
        self.hit(self.window_point(p)).map(|v| v.class().name().to_string_lossy().into_owned())
    }

    // ------------------------------------------------------------ drag and drop

    /// Moves an external drag carrying `payload` (as from Finder or another view: no source) to
    /// `p`, starting it if none is in flight — drop targets see `draggingEntered:`/`Updated:`,
    /// `.on_drop_hover` fires. Finish with [`Driver::release_drag`] or [`Driver::cancel_drag`].
    pub fn drag_payload_to(&self, p: Point, payload: &DragPayload) {
        let _scope = driving(&self.window, Modifiers::NONE);
        if self.session.borrow().is_none() {
            let pb = NSPasteboard::pasteboardWithUniqueName();
            pb.clearContents();
            let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
                crate::dnd::pasteboard_items(payload).into_iter().map(ProtocolObject::from_retained).collect();
            pb.writeObjects(&NSArray::from_retained_slice(&writers));
            self.session_begin(SynthSession { pasteboard: pb, source: self.window.contentView().expect("content view"), image: None }, Some(NSDragOperation::Copy | NSDragOperation::Generic | NSDragOperation::Link));
        }
        self.session_move(self.window_point(p));
    }

    /// Drops the drag in flight where it is (`performDragOperation:` on the accepting target).
    pub fn release_drag(&self) -> bool {
        let loc = match self.session.borrow().as_ref() {
            Some(s) => s.info.ivars().location.get(),
            None => return false,
        };
        let _scope = driving(&self.window, Modifiers::NONE);
        self.session_end(loc);
        self.last_drag.borrow().as_ref().is_some_and(|r| r.dropped)
    }

    /// Ends the drag in flight without a drop (`draggingExited:`).
    pub fn cancel_drag(&self) {
        let s = self.session.borrow_mut().take();
        if let Some(s) = s {
            let _scope = driving(&self.window, Modifiers::NONE);
            if let Some((d, _)) = &s.dest {
                let _: () = unsafe { msg_send![&**d, draggingExited: &*s.info] };
            }
            self.finish(s, None, false);
        }
    }

    /// External drag of `payload` to `p` and drop there; the drop target's answer.
    pub fn drop_payload(&self, p: Point, payload: &DragPayload) -> bool {
        self.drag_payload_to(p, payload);
        self.release_drag()
    }

    /// The last finished drag (source payload as read back, image size, destination, result).
    pub fn last_drag(&self) -> Option<DragReport> {
        self.last_drag.borrow().clone()
    }

    fn session_begin(&self, s: SynthSession, mask: Option<NSDragOperation>) {
        let image_size = s.image.as_ref().map(|i| {
            let sz = i.size();
            Size::new(sz.width, sz.height)
        });
        let mask = mask.unwrap_or_else(|| crate::dnd::source_mask(NSDraggingContext::WithinApplication));
        let info = TestDraggingInfo::new(&self.window, s, mask);
        *self.session.borrow_mut() = Some(Session { info, image_size, dest: None });
    }

    /// The registered drag destination under window point `loc`: the hit view or its nearest
    /// ancestor registered for a type on the pasteboard (AppKit's rule).
    fn destination(&self, loc: NSPoint, pb: &NSPasteboard) -> Option<Retained<NSView>> {
        let types = pb.types()?;
        let mut v = self.hit(loc);
        while let Some(view) = v {
            if view.registeredDraggedTypes().iter().any(|t| types.iter().any(|x| x.isEqualToString(&t))) {
                return Some(view);
            }
            // SAFETY: walking up a live hierarchy on the main thread.
            v = unsafe { view.superview() };
        }
        None
    }

    fn session_move(&self, loc: NSPoint) {
        let (info, old) = {
            let s = self.session.borrow();
            let Some(s) = s.as_ref() else { return };
            s.info.ivars().location.set(loc);
            (s.info.clone(), s.dest.clone())
        };
        let new = self.destination(loc, &info.ivars().pasteboard);
        let same = matches!((&old, &new), (Some((a, _)), Some(b)) if std::ptr::eq(&**a, &**b));
        if !same && let Some((d, _)) = &old {
            let _: () = unsafe { msg_send![&**d, draggingExited: &*info] };
        }
        let dest = new.map(|d| {
            let op: NSDragOperation = if same { unsafe { msg_send![&*d, draggingUpdated: &*info] } } else { unsafe { msg_send![&*d, draggingEntered: &*info] } };
            (d, op)
        });
        if let Some(s) = self.session.borrow_mut().as_mut() {
            s.dest = dest;
        }
    }

    fn session_end(&self, loc: NSPoint) {
        self.session_move(loc);
        let Some(s) = self.session.borrow_mut().take() else { return };
        let mut dropped = false;
        let mut dest_class = None;
        if let Some((d, op)) = &s.dest {
            let info = &*s.info;
            if *op != NSDragOperation::None {
                dest_class = Some(d.class().name().to_string_lossy().into_owned());
                let ok: bool = unsafe { msg_send![&**d, prepareForDragOperation: info] };
                if ok {
                    dropped = unsafe { msg_send![&**d, performDragOperation: info] };
                    if d.respondsToSelector(sel!(concludeDragOperation:)) {
                        let _: () = unsafe { msg_send![&**d, concludeDragOperation: info] };
                    }
                }
            } else {
                let _: () = unsafe { msg_send![&**d, draggingExited: info] };
            }
            if d.respondsToSelector(sel!(draggingEnded:)) {
                let _: () = unsafe { msg_send![&**d, draggingEnded: info] };
            }
        }
        self.finish(s, dest_class, dropped);
    }

    fn finish(&self, s: Session, destination: Option<String>, dropped: bool) {
        let pb = s.info.ivars().pasteboard.clone();
        let payload = crate::dnd::read_payload(&pb);
        crate::dnd::release_pasteboard(&pb);
        *self.last_drag.borrow_mut() = Some(DragReport { payload, image_size: s.image_size, destination, dropped });
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        if let Some(s) = self.session.get_mut().take() {
            crate::dnd::release_pasteboard(&s.info.ivars().pasteboard);
        }
    }
}

/// (characters, charactersIgnoringModifiers, key code, modifiers) of a key press on US-QWERTY.
fn key_spec(k: KeyEquivalent, mut m: Modifiers) -> (String, String, u16, Modifiers) {
    match k {
        KeyEquivalent::Key(key) => {
            let (chars, code) = match key {
                Key::Escape => ("\u{1b}", 53),
                Key::Return => ("\r", 36),
                Key::Delete => ("\u{7f}", 51),
                Key::ForwardDelete => ("\u{F728}", 117),
                Key::Tab => ("\t", 48),
                Key::Space => (" ", 49),
                Key::UpArrow => ("\u{F700}", 126),
                Key::DownArrow => ("\u{F701}", 125),
                Key::LeftArrow => ("\u{F702}", 123),
                Key::RightArrow => ("\u{F703}", 124),
                Key::Home => ("\u{F729}", 115),
                Key::End => ("\u{F72B}", 119),
                Key::PageUp => ("\u{F72C}", 116),
                Key::PageDown => ("\u{F72D}", 121),
            };
            (chars.to_string(), chars.to_string(), code, m)
        }
        KeyEquivalent::Char(c) => {
            let (code, needs_shift) = crate::events::us_qwerty_key(c).or_else(|| crate::events::us_qwerty_key(c.to_ascii_lowercase()).map(|(k, _)| (k, c.is_ascii_uppercase()))).unwrap_or((0, false));
            if needs_shift {
                m = m | Modifiers::SHIFT;
            }
            let typed = if m.contains(Modifiers::SHIFT) {
                crate::events::us_qwerty_key(c).map(|_| c).filter(|_| needs_shift).unwrap_or_else(|| c.to_ascii_uppercase())
            } else {
                c
            };
            (typed.to_string(), typed.to_string(), code, m)
        }
    }
}

// ---------------------------------------------------------------- NSDraggingInfo stand-in

pub struct DraggingInfoIvars {
    window: Retained<NSWindow>,
    pasteboard: Retained<NSPasteboard>,
    source: Retained<NSView>,
    image: Option<Retained<NSImage>>,
    mask: NSDragOperation,
    location: Cell<NSPoint>,
    seq: isize,
    formation: Cell<NSDraggingFormation>,
    animates: Cell<bool>,
    valid_items: Cell<isize>,
}

define_class!(
    /// The `NSDraggingInfo` of a synthesized drag: AppKit's own sessions are window-server
    /// objects; drop targets only read location, pasteboard, source and mask.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUITestDraggingInfo"]
    #[ivars = DraggingInfoIvars]
    struct TestDraggingInfo;

    unsafe impl NSObjectProtocol for TestDraggingInfo {}

    unsafe impl NSDraggingInfo for TestDraggingInfo {
        #[unsafe(method_id(draggingDestinationWindow))]
        fn destination_window(&self) -> Option<Retained<NSWindow>> {
            Some(self.ivars().window.clone())
        }
        #[unsafe(method(draggingSourceOperationMask))]
        fn source_mask(&self) -> NSDragOperation {
            self.ivars().mask
        }
        #[unsafe(method(draggingLocation))]
        fn location(&self) -> NSPoint {
            self.ivars().location.get()
        }
        #[unsafe(method(draggedImageLocation))]
        fn image_location(&self) -> NSPoint {
            self.ivars().location.get()
        }
        #[unsafe(method_id(draggedImage))]
        fn image(&self) -> Option<Retained<NSImage>> {
            self.ivars().image.clone()
        }
        #[unsafe(method_id(draggingPasteboard))]
        fn pasteboard(&self) -> Retained<NSPasteboard> {
            self.ivars().pasteboard.clone()
        }
        #[unsafe(method_id(draggingSource))]
        fn source(&self) -> Option<Retained<AnyObject>> {
            Some(Retained::into_super(Retained::into_super(Retained::into_super(self.ivars().source.clone()))))
        }
        #[unsafe(method(draggingSequenceNumber))]
        fn sequence(&self) -> isize {
            self.ivars().seq
        }
        #[unsafe(method(slideDraggedImageTo:))]
        fn slide(&self, _p: NSPoint) {}
        #[unsafe(method(draggingFormation))]
        fn formation(&self) -> NSDraggingFormation {
            self.ivars().formation.get()
        }
        #[unsafe(method(setDraggingFormation:))]
        fn set_formation(&self, f: NSDraggingFormation) {
            self.ivars().formation.set(f);
        }
        #[unsafe(method(animatesToDestination))]
        fn animates(&self) -> bool {
            self.ivars().animates.get()
        }
        #[unsafe(method(setAnimatesToDestination:))]
        fn set_animates(&self, b: bool) {
            self.ivars().animates.set(b);
        }
        #[unsafe(method(numberOfValidItemsForDrop))]
        fn valid_items(&self) -> isize {
            self.ivars().valid_items.get()
        }
        #[unsafe(method(setNumberOfValidItemsForDrop:))]
        fn set_valid_items(&self, n: isize) {
            self.ivars().valid_items.set(n);
        }
        #[unsafe(method(resetSpringLoading))]
        fn reset_spring_loading(&self) {}
        #[unsafe(method_id(namesOfPromisedFilesDroppedAtDestination:))]
        fn promised_names(&self, _dest: &NSURL) -> Option<Retained<NSArray<NSString>>> {
            None
        }
        #[unsafe(method(enumerateDraggingItemsWithOptions:forView:classes:searchOptions:usingBlock:))]
        fn enumerate_items(
            &self,
            _o: NSDraggingItemEnumerationOptions,
            _v: Option<&NSView>,
            _c: &NSArray<AnyClass>,
            _s: &NSDictionary<NSPasteboardReadingOptionKey, AnyObject>,
            _b: &block2::DynBlock<dyn Fn(NonNull<NSDraggingItem>, isize, NonNull<Bool>)>,
        ) {
        }
        #[unsafe(method(springLoadingHighlight))]
        fn spring_loading_highlight(&self) -> NSSpringLoadingHighlight {
            NSSpringLoadingHighlight::None
        }
    }

    impl TestDraggingInfo {
        /// Private AppKit accessor SwiftUI's drop view reads (dnd-probe).
        #[unsafe(method(_lastDragDestinationOperation))]
        fn last_destination_operation(&self) -> usize {
            0
        }
    }
);

impl TestDraggingInfo {
    fn new(window: &NSWindow, s: SynthSession, mask: NSDragOperation) -> Retained<TestDraggingInfo> {
        thread_local! {
            static SEQ: Cell<isize> = const { Cell::new(1) };
        }
        let mtm = MainThreadMarker::new().expect("main thread");
        let seq = SEQ.with(|c| c.replace(c.get() + 1));
        let this = TestDraggingInfo::alloc(mtm).set_ivars(DraggingInfoIvars {
            window: window.retain(),
            pasteboard: s.pasteboard,
            source: s.source,
            image: s.image,
            mask,
            location: Cell::new(NSPoint::ZERO),
            seq,
            formation: Cell::new(NSDraggingFormation::Default),
            animates: Cell::new(false),
            valid_items: Cell::new(1),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}
