//! `StatusPanel` — SwiftUI's `MenuBarExtra { … }.menuBarExtraStyle(.window)` window
//! (`SwiftUI.MenuBarExtraWindow<Content>`, an `NSPanel` subclass), re-implemented from SwiftUI on
//! macOS 26.5 as measured in `sage-rs-lab/KitExtract/menubarextra-probe` (API.md §7a):
//!
//! * `init`: `super.init(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel,
//!   .fullSizeContentView], defer: false)`, clear background, `isReleasedWhenClosed = false`,
//!   `isOpaque = false`, `hasShadow = true`, level 101 (`.popUpMenu`), `hidesOnDeactivate = false`,
//!   collection behavior `.canJoinAllApplications`, tabbing disallowed.
//! * overrides: `canBecomeKey` YES, `canBecomeMain` NO, `_hasActiveAppearance` / `_hasActiveControls`
//!   YES, `shadowOptions` 0x12, `_cornerMask` = black rounded rect radius r (`(2r+1)²` image, cap
//!   insets r, stretch) with r = 16 under the macOS 26 design ("Solarium") else 6; `setFrame:display:`
//!   and `makeKeyAndOrderFront:` re-anchor the origin with `windowOrigin(for:)` ([`panel_origin`]).
//! * background: Liquid Glass (`_Glass.menu` in a radius-r rounded rect) under Solarium, else a
//!   `.thin` material — kit uses `NSGlassEffectView` / an `.menu` `NSVisualEffectView`.
//! * behaviour (`WindowMenuBarExtraBehavior`): the item's button toggles; show = highlight the
//!   button, `makeKeyAndOrderFront`, a global left/right mouse-down monitor and a local left
//!   mouse-down monitor that hide it for clicks outside the panel and the item; hide = un-highlight,
//!   `orderOut`, monitors removed. No explicit animation: AppKit's default for this window type.
//!   kit adds the spec'd closes: Esc (`cancelOperation:`), app deactivation, another window
//!   becoming key.
//!
//! The anchor (the status button's window) comes from a closure, so the panel is testable without
//! a real `NSStatusItem` in the menu bar.

use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSEventMask, NSGlassEffectView, NSImage,
    NSImageResizingMode, NSPanel, NSPopUpMenuWindowLevel, NSResponder, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask, NSWindowTabbingMode,
};
use objc2_foundation::{NSBundle, NSEdgeInsets, NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use super::app::mtm;
use crate::geometry::Size;
use crate::guard::contain;
use crate::host::Host;

/// `windowOrigin(for:)`: the panel's top edge sits this far below the status item's window.
pub const STATUS_PANEL_GAP: f64 = 2.0;
/// `MenuBarExtraWindow.shadowOptions` (private `NSWindow` shadow flags; `NSPanel` answers 2).
pub const STATUS_PANEL_SHADOW_OPTIONS: usize = 0x12;
/// SwiftUI's private `cornerRadius`: `Solarium.isEnabled ? 16 : 6`.
pub const STATUS_PANEL_RADIUS_GLASS: f64 = 16.0;
pub const STATUS_PANEL_RADIUS_CLASSIC: f64 = 6.0;

/// Where the panel hangs (screen coordinates, y up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelAnchor {
    /// Frame of the status button's window (the item's slot in the menu bar).
    pub rect: NSRect,
    /// Frame (not visible frame) of that window's screen (`?? NSScreen.main`).
    pub screen: NSRect,
    /// `windowNumber` of the button's window: clicks there belong to the item (it toggles).
    pub window_number: isize,
}

/// `MenuBarExtraWindow.windowOrigin(for:)`: left edge on the item's left edge unless the panel
/// would pass the screen's right edge — then its right edge on the item's right edge; top
/// [`STATUS_PANEL_GAP`] below the item.
pub fn panel_origin(anchor: NSRect, size: NSSize, screen: NSRect) -> NSPoint {
    let screen_max_x = screen.origin.x + screen.size.width;
    let x = if screen_max_x >= anchor.origin.x + size.width {
        anchor.origin.x
    } else {
        anchor.origin.x - (size.width - anchor.size.width)
    };
    NSPoint::new(x, anchor.origin.y - (size.height + STATUS_PANEL_GAP))
}

/// SwiftUI's `Solarium.isEnabled`: macOS 26 design unless the app opts out with
/// `UIDesignRequiresCompatibility` (kit binaries link the macOS 26 SDK).
pub fn uses_glass_design() -> bool {
    if AnyClass::get(c"NSGlassEffectView").is_none() {
        return false;
    }
    let key = NSString::from_str("UIDesignRequiresCompatibility");
    let opted_out = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&key)
        .and_then(|v| v.downcast::<objc2_foundation::NSNumber>().ok())
        .is_some_and(|n| n.boolValue());
    !opted_out
}

/// The panel's corner radius for this process.
pub fn status_panel_corner_radius() -> f64 {
    if uses_glass_design() { STATUS_PANEL_RADIUS_GLASS } else { STATUS_PANEL_RADIUS_CLASSIC }
}

type Callback = Rc<dyn Fn()>;
type HighlightFn = Rc<dyn Fn(bool)>;

struct Inner {
    panel: Retained<StatusPanelWindow>,
    host: Host,
    anchor: Box<dyn Fn() -> Option<PanelAnchor>>,
    open: Cell<bool>,
    on_open: RefCell<Option<Callback>>,
    on_close: RefCell<Option<Callback>>,
    highlight: RefCell<Option<HighlightFn>>,
    /// `NSEvent` monitor tokens while open.
    monitors: RefCell<Vec<Retained<AnyObject>>>,
    /// Notification-center observer tokens while open.
    observers: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

pub struct StatusPanelIvars {
    owner: RefCell<Weak<Inner>>,
    radius: f64,
    corner_mask: OnceCell<Retained<NSImage>>,
}

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIStatusPanel"]
    #[ivars = StatusPanelIvars]
    pub struct StatusPanelWindow;

    impl StatusPanelWindow {
        /// SwiftUI: YES (text fields inside work; the non-activating panel never activates the
        /// app). A QA-parked panel never becomes key.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            !crate::testing::park::is_parked(self)
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }

        /// Controls draw active even while the app is inactive (SwiftUI override).
        #[unsafe(method(_hasActiveAppearance))]
        fn has_active_appearance(&self) -> bool {
            true
        }

        #[unsafe(method(_hasActiveControls))]
        fn has_active_controls(&self) -> bool {
            true
        }

        #[unsafe(method(shadowOptions))]
        fn shadow_options(&self) -> usize {
            STATUS_PANEL_SHADOW_OPTIONS
        }

        /// Rounded window shape (window server clips + shadows by it), SwiftUI's mask verbatim.
        #[unsafe(method_id(_cornerMask))]
        fn corner_mask(&self) -> Option<Retained<NSImage>> {
            contain("StatusPanel._cornerMask", || self.ivars().corner_mask.get_or_init(|| corner_mask_image(self.ivars().radius)).clone())
        }

        /// Size changes keep the panel hanging from the item (SwiftUI's `setFrame(_:display:)`).
        #[unsafe(method(setFrame:display:))]
        fn set_frame_display(&self, frame: NSRect, display: bool) {
            let r = contain("StatusPanel.setFrame:display:", || self.anchored(frame)).unwrap_or(frame);
            // SAFETY: forwarding to NSWindow's implementation.
            let _: () = unsafe { msg_send![super(self), setFrame: r, display: display] };
        }

        /// Esc (and ⌘.) reach the window as `cancelOperation:` when nothing inside handles them.
        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            let inner = self.ivars().owner.borrow().upgrade();
            if let Some(inner) = inner {
                contain("StatusPanel.cancelOperation:", || close(&inner));
            }
        }
    }

    unsafe impl NSObjectProtocol for StatusPanelWindow {}
);

impl StatusPanelWindow {
    fn anchored(&self, frame: NSRect) -> NSRect {
        let inner = self.ivars().owner.borrow().upgrade();
        match inner.and_then(|i| (i.anchor)()) {
            Some(a) => NSRect::new(panel_origin(a.rect, frame.size, a.screen), frame.size),
            None => frame,
        }
    }
}

fn corner_mask_image(r: f64) -> Retained<NSImage> {
    let side = 2.0 * r + 1.0;
    let draw = RcBlock::new(move |rect: NSRect| -> Bool {
        NSColor::blackColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, r, r).fill();
        Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(side, side), false, &draw);
    img.setCapInsets(NSEdgeInsets { top: r, left: r, bottom: r, right: r });
    img.setResizingMode(NSImageResizingMode(1)); // .stretch
    img
}

/// SwiftUI's window background: glass (macOS 26 design) or a material, clipped to the radius.
fn background_view(frame: NSRect, radius: f64, glass: bool) -> Retained<NSView> {
    let mtm = mtm();
    let fill = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    let v: Retained<NSView> = if glass {
        let g = NSGlassEffectView::new(mtm);
        g.setCornerRadius(radius);
        Retained::into_super(g)
    } else {
        let e = NSVisualEffectView::new(mtm);
        e.setMaterial(NSVisualEffectMaterial::Menu);
        e.setState(NSVisualEffectState::Active);
        e.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        Retained::into_super(e)
    };
    // Sized before the autoresizing mask applies (a 0×0 start pins its margins and grows the window).
    v.setFrame(frame);
    v.setAutoresizingMask(fill);
    v
}

/// Handle to a status panel (clones share it).
#[derive(Clone)]
pub struct StatusPanel {
    inner: Rc<Inner>,
}

impl StatusPanel {
    /// A closed panel hosting `host`, `size` = initial content size; afterwards it follows the
    /// host's ideal size like an `NSHostingController` window (`Host::on_ideal_size` is taken).
    /// `anchor` locates the status button's window each time the panel is placed.
    pub fn new(host: Host, size: Size, anchor: impl Fn() -> Option<PanelAnchor> + 'static) -> StatusPanel {
        let mtm = mtm();
        let glass = uses_glass_design();
        let radius = if glass { STATUS_PANEL_RADIUS_GLASS } else { STATUS_PANEL_RADIUS_CLASSIC };
        let this = StatusPanelWindow::alloc(mtm).set_ivars(StatusPanelIvars {
            owner: RefCell::new(Weak::new()),
            radius,
            corner_mask: OnceCell::new(),
        });
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel | NSWindowStyleMask::FullSizeContentView;
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size.width, size.height));
        // SAFETY: NSPanel designated initializer.
        let p: Retained<StatusPanelWindow> = unsafe {
            msg_send![super(this), initWithContentRect: rect, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        p.setBackgroundColor(Some(&NSColor::clearColor()));
        // SAFETY: we own the panel through `Retained`.
        unsafe { p.setReleasedWhenClosed(false) };
        p.setOpaque(false);
        p.setHasShadow(true);
        p.setLevel(NSPopUpMenuWindowLevel);
        p.setHidesOnDeactivate(false);
        p.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllApplications);
        p.setTabbingMode(NSWindowTabbingMode::Disallowed);

        // Content: rounded clip container → background material + host view.
        let container = NSView::initWithFrame(NSView::alloc(mtm), rect);
        container.setWantsLayer(true);
        if let Some(layer) = container.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        container.addSubview(&background_view(container.bounds(), radius, glass));
        let content = host.ns_view();
        content.setFrame(container.bounds());
        content.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        container.addSubview(&content);
        p.setContentView(Some(&container));

        let inner = Rc::new(Inner {
            panel: p,
            host: host.clone(),
            anchor: Box::new(anchor),
            open: Cell::new(false),
            on_open: RefCell::new(None),
            on_close: RefCell::new(None),
            highlight: RefCell::new(None),
            monitors: RefCell::new(Vec::new()),
            observers: RefCell::new(Vec::new()),
        });
        *inner.panel.ivars().owner.borrow_mut() = Rc::downgrade(&inner);
        let weak = Rc::downgrade(&inner);
        host.on_ideal_size(move |size, _anim| {
            if let Some(inner) = weak.upgrade() {
                fit_content(&inner, size);
            }
        });
        StatusPanel { inner }
    }

    /// SwiftUI `show()`: lay out the content, hang the panel from the item, highlight the item,
    /// `makeKeyAndOrderFront` (non-activating: the app is not activated), close monitors on.
    pub fn open(&self) {
        let inner = &self.inner;
        if inner.open.get() {
            return;
        }
        inner.host.render_now();
        // The ideal size callback only reports changes: one computed before it was set counts too.
        fit_content(inner, inner.host.ideal_size());
        let frame = inner.panel.frame();
        let placed = inner.panel.anchored(frame);
        inner.panel.setFrameOrigin(placed.origin);
        inner.open.set(true);
        let highlight = inner.highlight.borrow().clone();
        if let Some(h) = highlight {
            h(true);
        }
        inner.panel.makeKeyAndOrderFront(None);
        install_close_triggers(inner);
        let cb = inner.on_open.borrow().clone();
        if let Some(cb) = cb {
            contain("StatusPanel.on_open", || cb());
        }
    }

    /// SwiftUI `hide()`: un-highlight, `orderOut`, monitors off; `on_close` runs.
    pub fn close(&self) {
        close(&self.inner);
    }

    /// The status button's action (`toggleWindow:`): open ⇄ closed; an open panel left on
    /// another Space moves to the current one.
    pub fn toggle(&self) {
        let inner = &self.inner;
        if !inner.open.get() {
            return self.open();
        }
        if inner.panel.isOnActiveSpace() {
            return self.close();
        }
        inner.panel.orderOut(None);
        let placed = inner.panel.anchored(inner.panel.frame());
        inner.panel.setFrameOrigin(placed.origin);
        inner.panel.makeKeyAndOrderFront(None);
    }

    pub fn is_open(&self) -> bool {
        self.inner.open.get()
    }

    pub fn on_open(&self, f: impl Fn() + 'static) {
        *self.inner.on_open.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_close(&self, f: impl Fn() + 'static) {
        *self.inner.on_close.borrow_mut() = Some(Rc::new(f));
    }

    /// What the local mouse-down monitor does with a click in window `window_number`: closes the
    /// panel unless the click is in the panel or the item's window (the item toggles itself).
    /// Public so tests drive the decision without real events.
    pub fn handle_mouse_down(&self, window_number: isize) {
        handle_mouse_down(&self.inner, window_number);
    }

    /// Where the panel goes for its current size (`None`: no anchor available).
    pub fn anchored_frame(&self) -> Option<NSRect> {
        let a = (self.inner.anchor)()?;
        let size = self.inner.panel.frame().size;
        Some(NSRect::new(panel_origin(a.rect, size, a.screen), size))
    }

    pub fn frame(&self) -> NSRect {
        self.inner.panel.frame()
    }

    pub fn corner_radius(&self) -> f64 {
        self.inner.panel.ivars().radius
    }

    pub fn host(&self) -> &Host {
        &self.inner.host
    }

    pub fn ns_panel(&self) -> &NSPanel {
        &self.inner.panel
    }

    /// The status item highlights its button while the panel is open.
    pub(crate) fn set_highlight(&self, f: impl Fn(bool) + 'static) {
        *self.inner.highlight.borrow_mut() = Some(Rc::new(f));
    }

    /// Target object for the status button (`toggle:`).
    pub(crate) fn toggle_target(&self) -> Retained<NSObject> {
        let t = PanelToggleTarget::alloc(mtm()).set_ivars(self.clone());
        // SAFETY: NSObject's designated initializer.
        let t: Retained<PanelToggleTarget> = unsafe { msg_send![super(t), init] };
        Retained::into_super(t)
    }
}

/// Window size = the content's ideal size (`NSHostingController` sizing); re-hung by `setFrame:`.
fn fit_content(inner: &Inner, size: Size) {
    if !(size.width > 0.0 && size.height > 0.0 && size.width.is_finite() && size.height.is_finite()) {
        return;
    }
    let cur = inner.panel.frame().size;
    if (cur.width - size.width).abs() > 0.01 || (cur.height - size.height).abs() > 0.01 {
        inner.panel.setContentSize(NSSize::new(size.width, size.height));
    }
}

fn handle_mouse_down(inner: &Rc<Inner>, window_number: isize) {
    if !inner.open.get() || window_number == inner.panel.windowNumber() {
        return;
    }
    if (inner.anchor)().is_some_and(|a| a.window_number == window_number) {
        return;
    }
    close(inner);
}

fn close(inner: &Rc<Inner>) {
    if !inner.open.replace(false) {
        return;
    }
    let monitors = std::mem::take(&mut *inner.monitors.borrow_mut());
    for m in monitors {
        // SAFETY: tokens returned by `addGlobal/LocalMonitorForEventsMatchingMask:handler:`.
        unsafe { NSEvent::removeMonitor(&m) };
    }
    let observers = std::mem::take(&mut *inner.observers.borrow_mut());
    let center = NSNotificationCenter::defaultCenter();
    for o in observers {
        // SAFETY: tokens returned by `addObserverForName:…`.
        unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&*o)) };
    }
    let highlight = inner.highlight.borrow().clone();
    if let Some(h) = highlight {
        h(false);
    }
    inner.panel.orderOut(None);
    let cb = inner.on_close.borrow().clone();
    if let Some(cb) = cb {
        contain("StatusPanel.on_close", || cb());
    }
}

fn install_close_triggers(inner: &Rc<Inner>) {
    let mut monitors = Vec::new();
    // Clicks in other apps (SwiftUI: left | right mouse down).
    let weak = Rc::downgrade(inner);
    let global = RcBlock::new(move |_e: NonNull<NSEvent>| {
        if let Some(inner) = weak.upgrade() {
            contain("StatusPanel global mouse-down monitor", || close(&inner));
        }
    });
    if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown, &global) {
        monitors.push(m);
    }
    // Clicks in this app's other windows (SwiftUI: left mouse down); the event passes on.
    let weak = Rc::downgrade(inner);
    let local = RcBlock::new(move |e: NonNull<NSEvent>| -> *mut NSEvent {
        if let Some(inner) = weak.upgrade() {
            // SAFETY: AppKit passes a valid event.
            let n = unsafe { e.as_ref() }.windowNumber();
            contain("StatusPanel local mouse-down monitor", || handle_mouse_down(&inner, n));
        }
        e.as_ptr()
    });
    // SAFETY: block signature matches the handler type.
    if let Some(m) = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &local) } {
        monitors.push(m);
    }
    *inner.monitors.borrow_mut() = monitors;

    let center = NSNotificationCenter::defaultCenter();
    let mut observers = Vec::new();
    // App deactivation.
    let weak = Rc::downgrade(inner);
    let resign = RcBlock::new(move |_n: NonNull<NSNotification>| {
        if let Some(inner) = weak.upgrade() {
            contain("StatusPanel app did resign active", || close(&inner));
        }
    });
    // SAFETY: AppKit notification name; the center copies the block.
    let o = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(objc2_app_kit::NSApplicationDidResignActiveNotification), None, None, &resign)
    };
    observers.push(o);
    // Another window becoming key (a main window brought forward, a dialog).
    let weak = Rc::downgrade(inner);
    let key = RcBlock::new(move |n: NonNull<NSNotification>| {
        let Some(inner) = weak.upgrade() else { return };
        // SAFETY: valid notification.
        let obj = unsafe { n.as_ref() }.object();
        let ours = obj.is_some_and(|o| std::ptr::eq(Retained::as_ptr(&o), Retained::as_ptr(&inner.panel).cast::<AnyObject>()));
        if !ours {
            contain("StatusPanel other window did become key", || close(&inner));
        }
    });
    // SAFETY: as above.
    let o = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(objc2_app_kit::NSWindowDidBecomeKeyNotification), None, None, &key)
    };
    observers.push(o);
    *inner.observers.borrow_mut() = observers;
}

impl Drop for Inner {
    fn drop(&mut self) {
        *self.panel.ivars().owner.borrow_mut() = Weak::new();
        for m in self.monitors.get_mut().drain(..) {
            // SAFETY: monitor tokens.
            unsafe { NSEvent::removeMonitor(&m) };
        }
        let center = NSNotificationCenter::defaultCenter();
        for o in self.observers.get_mut().drain(..) {
            // SAFETY: observer tokens.
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&*o)) };
        }
        self.panel.orderOut(None);
    }
}

define_class!(
    /// The status button's target: `toggle:` = `toggleWindow:`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIStatusPanelTarget"]
    #[ivars = StatusPanel]
    struct PanelToggleTarget;

    impl PanelToggleTarget {
        #[unsafe(method(toggle:))]
        fn toggle(&self, _sender: Option<&AnyObject>) {
            let panel = self.ivars().clone();
            contain("StatusPanel toggle:", || panel.toggle());
        }
    }

    unsafe impl NSObjectProtocol for PanelToggleTarget {}
);

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    #[test]
    fn origin_hangs_2pt_below_left_aligned() {
        // Item at x 1000 in a 24 pt menu bar on a 1512×982 screen; 280×200 panel.
        let o = panel_origin(r(1000.0, 958.0, 30.0, 24.0), NSSize::new(280.0, 200.0), r(0.0, 0.0, 1512.0, 982.0));
        assert_eq!((o.x, o.y), (1000.0, 958.0 - 202.0));
    }

    #[test]
    fn origin_right_aligns_at_screen_edge() {
        let screen = r(0.0, 0.0, 1512.0, 982.0);
        // 1300 + 280 > 1512 → right edge on the item's right edge (1330).
        let o = panel_origin(r(1300.0, 958.0, 30.0, 24.0), NSSize::new(280.0, 200.0), screen);
        assert_eq!(o.x, 1330.0 - 280.0);
        // Exactly touching the edge stays left-aligned (SwiftUI compares with >=).
        let o = panel_origin(r(1232.0, 958.0, 30.0, 24.0), NSSize::new(280.0, 200.0), screen);
        assert_eq!(o.x, 1232.0);
    }

    #[test]
    fn origin_on_secondary_screen() {
        // Screen to the left of the main one (negative x).
        let screen = r(-1920.0, 0.0, 1920.0, 1080.0);
        let o = panel_origin(r(-200.0, 1055.0, 28.0, 25.0), NSSize::new(280.0, 300.0), screen);
        assert_eq!((o.x, o.y), (-200.0 - 252.0, 1055.0 - 302.0));
    }
}
