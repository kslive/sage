//! UI test driver: hosts a [`Host`] in an offscreen, never-shown borderless window; input goes
//! through [`events::Driver`] (synthesized `NSEvent`s routed like a key window would get them —
//! `sendEvent:` itself drops mouse events for windows that are not on screen). Nothing here is
//! ordered on screen or activated: the process's activation policy is set to `Prohibited`.

pub mod events;
pub mod park;

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType, NSEventType, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopRunResult};
use objc2_foundation::{NSNotificationCenter, NSPoint, NSRect, NSSize};
use objc2::runtime::AnyObject;
use objc2_quartz_core::{CAAnimation, CALayer, CAMediaTiming};

use crate::events::{KeyEquivalent, Modifiers};
use crate::geometry::{Point, Size};
use crate::host::Host;

define_class!(
    /// The test window: `isKeyWindow` answers a test-controlled flag (never really key — no
    /// `makeKeyWindow`, no activation) and it refuses to become key.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUITestWindow"]
    #[ivars = Cell<bool>]
    struct KeyOverrideWindow;

    impl KeyOverrideWindow {
        #[unsafe(method(isKeyWindow))]
        fn is_key_window(&self) -> bool {
            self.ivars().get()
        }

        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }
    }
);

/// Compare AppKit's actual cursor after a mouse move, scroll or re-render.
pub fn cursor_is(expected: crate::view::Cursor) -> bool {
    std::ptr::eq(&*objc2_app_kit::NSCursor::currentCursor(), &*expected.ns())
}

/// An offscreen window hosting one [`Host`].
pub struct TestWindow {
    window: Retained<NSWindow>,
    key: Retained<KeyOverrideWindow>,
    host: Host,
    driver: events::Driver,
}

impl TestWindow {
    /// Installs `host` as the content of a borderless window of `size` far off screen (never
    /// ordered in) and renders it.
    pub fn new(host: &Host, size: Size) -> TestWindow {
        let mtm = MainThreadMarker::new().expect("kit-ui tests must run on the main thread");
        NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let rect = NSRect::new(NSPoint::new(-30000.0, -30000.0), NSSize::new(size.width, size.height));
        let this = KeyOverrideWindow::alloc(mtm).set_ivars(Cell::new(false));
        // SAFETY: NSWindow's designated initializer with valid arguments.
        let key: Retained<KeyOverrideWindow> = unsafe {
            msg_send![super(this), initWithContentRect: rect, styleMask: NSWindowStyleMask::Borderless, backing: NSBackingStoreType::Buffered, defer: false]
        };
        let window: Retained<NSWindow> = Retained::into_super(key.clone());
        // SAFETY: we keep our own strong reference.
        unsafe { window.setReleasedWhenClosed(false) };
        let view = host.ns_view();
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        window.setContentView(Some(&view));
        host.render_now();
        let driver = events::Driver::new(&window);
        TestWindow { window, key, host: host.clone(), driver }
    }

    pub fn window(&self) -> &NSWindow {
        &self.window
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    /// Test-only key state: `isKeyWindow` answers `key` and the window posts
    /// `NSWindowDidBecomeKey`/`DidResignKey` like AppKit would — the app is never activated and
    /// no other app loses focus.
    pub fn set_key_for_test(&self, key: bool) {
        self.key.ivars().set(key);
        // SAFETY: AppKit notification names.
        let name = unsafe { if key { objc2_app_kit::NSWindowDidBecomeKeyNotification } else { objc2_app_kit::NSWindowDidResignKeyNotification } };
        unsafe { NSNotificationCenter::defaultCenter().postNotificationName_object(name, Some(&self.window)) };
    }

    /// The input driver of this window (everything [`events::Driver`] offers).
    pub fn driver(&self) -> &events::Driver {
        &self.driver
    }

    /// Delivers one synthesized mouse event of `kind` at `p` (host view coordinates, origin
    /// top-left): left down/dragged/up and mouse moved only. Right clicks are refused, and so is
    /// any event whose hit view is not an kit-ui host view (an `NSPopUpButton`/menu control):
    /// those would start a real, system-wide menu-tracking session that grabs the keyboard.
    pub fn mouse(&self, kind: NSEventType, p: Point) {
        self.driver.mouse(kind, p, Modifiers::NONE);
    }

    /// Left click (mouse down + up) at `p` (host view coordinates).
    pub fn click(&self, p: Point) {
        self.driver.click(p);
    }

    /// Left click with modifier keys held (⌘/⇧-click).
    pub fn click_with(&self, p: Point, m: Modifiers) {
        self.driver.click_with(p, m);
    }

    /// Key press through the local key monitors and the first responder ([`events::Driver::key`]).
    pub fn key(&self, k: impl Into<KeyEquivalent>, m: Modifiers) -> bool {
        self.driver.key(k, m)
    }

    /// `insertText:` into the first responder ([`events::Driver::type_text`]).
    pub fn type_text(&self, s: &str) -> bool {
        self.driver.type_text(s)
    }

    /// Clicks the centre of the first `Text` showing exactly `text`; `false` when there is none.
    pub fn click_text(&self, text: &str) -> bool {
        match self.host.frame_of_text(text) {
            Some(r) => {
                self.click(Point::new(r.mid_x(), r.mid_y()));
                true
            }
            None => false,
        }
    }

    /// Runs the main run loop for `seconds` (coalesced renders, timers, after-render callbacks).
    pub fn pump(&self, seconds: f64) {
        pump(seconds);
    }

    /// A live resize: `viewWillStartLiveResize`, then one `setFrame:display:` per size (the
    /// host lays out synchronously; `each` runs after every step), then `viewDidEndLiveResize`.
    pub fn live_resize(&self, sizes: impl IntoIterator<Item = Size>, mut each: impl FnMut(Size)) {
        let view = self.host.ns_view();
        // SAFETY: plain NSView notifications without arguments.
        let _: () = unsafe { msg_send![&*view, viewWillStartLiveResize] };
        for size in sizes {
            let origin = self.window.frame().origin;
            self.window.setFrame_display(NSRect::new(origin, NSSize::new(size.width, size.height)), true);
            each(size);
        }
        let _: () = unsafe { msg_send![&*view, viewDidEndLiveResize] };
    }
}

/// Identity of one reconciler-mounted layer ([`Host::layer_identities`]): pointers of the node's
/// container layer, content layer and `.mask` root, comparable across renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerIdentity {
    /// 0 for the window content, the scroll view's node key for a scroll document.
    pub surface: u64,
    pub key: u64,
    pub plane: u32,
    pub layer: usize,
    pub content: Option<usize>,
    pub mask: Option<usize>,
}

/// Every layer under `view`'s layer — sublayers (planes, natives, scroll documents) and masks.
pub fn layer_tree(view: &NSView) -> Vec<Retained<CALayer>> {
    fn walk(l: &CALayer, out: &mut Vec<Retained<CALayer>>) {
        out.push(l.retain());
        if let Some(m) = l.mask() {
            walk(&m, out);
        }
        // SAFETY: plain getter.
        if let Some(subs) = unsafe { l.sublayers() } {
            for s in subs.iter() {
                walk(&s, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(l) = view.layer() {
        walk(&l, &mut out);
    }
    out
}

/// Runs the display pass (`displayIfNeeded`) of every layer under `view` outside kit-ui's
/// transactions, as the window's commit does: content redrawn there (text after a resize) must
/// not pick up implicit actions either.
pub fn display_layers(view: &NSView) {
    for l in layer_tree(view) {
        l.displayIfNeeded();
    }
}

/// Layers under `view` with attached animations, as `Class[keys] bounds` descriptions. Skipped:
/// animations repeating forever (explicit `repeat_forever` animations, spinners — not caused by
/// an update) and AppKit's scroller layers (overlay scrollers fade themselves in and out).
pub fn animated_layers(view: &NSView) -> Vec<String> {
    animation_descriptions(view, false)
}

/// Like `animated_layers` but exclude elapsed, automatically removed one-shots.
/// A parked window can go without a compositor commit for seconds after the
/// final frame. Its layers still report the animation keys during that time.
pub fn running_animated_layers(view: &NSView) -> Vec<String> {
    animation_descriptions(view, true)
}

/// A parked window can keep a finished animation attached until its next
/// compositor commit. Only discount known, auto-removing one-shots. The
/// start time is in the layer's clock, including any ancestor pause.
pub fn elapsed_one_shot(layer: &CALayer, a: &CAAnimation, now: f64) -> bool {
    if !a.isRemovedOnCompletion() || a.beginTime() <= 0.0 || a.speed() <= 0.0
        || a.autoreverses() || a.repeatCount() != 0.0 || a.repeatDuration() != 0.0
    {
        return false;
    }
    let local = layer.convertTime_fromLayer(now, None);
    let elapsed = (local - a.beginTime()) * f64::from(a.speed()) + a.timeOffset();
    elapsed >= a.duration()
}

#[test]
fn animation_clock_distinguishes_elapsed_from_active_and_delayed() {
    let layer = CALayer::layer();
    let a = objc2_quartz_core::CABasicAnimation::animationWithKeyPath(None);
    a.setDuration(0.5);
    assert!(!elapsed_one_shot(&layer, &a, 100.0));
    a.setBeginTime(5.0);
    assert!(!elapsed_one_shot(&layer, &a, 4.0));
    assert!(!elapsed_one_shot(&layer, &a, 5.499));
    assert!(elapsed_one_shot(&layer, &a, 5.50));
    layer.setSpeed(0.0);
    layer.setTimeOffset(5.1);
    assert!(!elapsed_one_shot(&layer, &a, 30.0));
    layer.setSpeed(1.0);
    layer.setTimeOffset(0.0);
    a.setSpeed(0.5);
    assert!(!elapsed_one_shot(&layer, &a, 5.75));
    a.setTimeOffset(0.25);
    assert!(elapsed_one_shot(&layer, &a, 5.75));
    a.setSpeed(0.0);
    assert!(!elapsed_one_shot(&layer, &a, 30.0));
    a.setSpeed(1.0);
    a.setAutoreverses(true);
    assert!(!elapsed_one_shot(&layer, &a, 30.0));
    a.setAutoreverses(false);
    a.setRepeatCount(f32::INFINITY);
    assert!(!elapsed_one_shot(&layer, &a, 30.0));
    a.setRepeatCount(0.0);
    a.setRemovedOnCompletion(false);
    assert!(!elapsed_one_shot(&layer, &a, 30.0));
}

fn animation_descriptions(view: &NSView, running: bool) -> Vec<String> {
    let now = objc2_quartz_core::CACurrentMediaTime();
    layer_tree(view)
        .iter()
        .filter_map(|l| {
            if let Some(d) = l.delegate() {
                // SAFETY: a layer delegate is an Objective-C object.
                let d: &AnyObject = unsafe { &*(Retained::as_ptr(&d) as *const AnyObject) };
                if d.class().name().to_string_lossy().contains("Scroller") {
                    return None;
                }
            }
            let keys: Vec<String> = l
                .animationKeys()?
                .iter()
                // SAFETY: plain getter with a key the layer just reported.
                .filter(|k| unsafe { l.animationForKey(k) }.is_some_and(|a| {
                    if a.repeatCount().is_infinite() || a.repeatDuration().is_infinite() {
                        return false;
                    }
                    !running || !elapsed_one_shot(l, &a, now)
                }))
                .map(|k| k.to_string())
                .collect();
            (!keys.is_empty()).then(|| format!("{}{keys:?} bounds {:?}", l.class().name().to_string_lossy(), l.bounds().size))
        })
        .collect()
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        self.window.setContentView(None);
        self.window.close();
    }
}

/// Runs the main run loop (default mode) for `seconds`.
pub fn pump(seconds: f64) {
    // SAFETY: the default mode constant is valid for the process lifetime.
    let mode = unsafe { kCFRunLoopDefaultMode };
    // AppKit can stop the run loop after a window or application event.
    // A timing test must still observe the requested interval. Resume only
    // an interrupted run, and never spin an empty run loop.
    let start = std::time::Instant::now();
    let mut remaining = seconds;
    while CFRunLoop::run_in_mode(mode, remaining, false) == CFRunLoopRunResult::Stopped {
        remaining = seconds - start.elapsed().as_secs_f64();
        if remaining <= 0.0 || !remaining.is_finite() {
            break;
        }
    }
}

/// Frame of a live host for animation strips: the host view's whole layer tree as composited right
/// now (presentation state of running animations, `CATransition` cross-fades, filters, shadows),
/// rendered with `CARenderer` at `scale` under the window's effective appearance
/// ([`crate::snapshot::capture_live`]). The host must be in a window (`TestWindow`, a parked window).
pub fn capture_presentation(host: &Host, scale: f64) -> Result<crate::gfx::RgbaImage, String> {
    capture_presentation_series(host, scale, &[0.0]).map(|mut frames| frames.remove(0))
}

/// Frame-by-frame inspection of the current commit. Offsets in seconds, relative
/// to the first composited frame. No application timers run between samples. Use
/// `pump` and a fresh series at each state change (such as a reversal).
pub fn capture_presentation_series(host: &Host, scale: f64, times: &[f64]) -> Result<Vec<crate::gfx::RgbaImage>, String> {
    let view = host.ns_view();
    let layer = view.layer().ok_or("host view has no layer")?;
    let b = view.bounds();
    let appearance = objc2_app_kit::NSAppearanceCustomization::effectiveAppearance(&*view);
    let out = std::cell::RefCell::new(None);
    let block = block2::RcBlock::new(|| {
        *out.borrow_mut() = Some(crate::snapshot::capture_live_series(&layer, Size::new(b.size.width, b.size.height), scale, times));
    });
    appearance.performAsCurrentDrawingAppearance(&block);
    drop(block);
    out.into_inner().unwrap_or_else(|| Err("appearance block did not run".into()))
}

/// Scroll-driven re-reconciles (lazy rows re-culled after the visible rect moved) run on the main
/// thread so far — perf tests assert scrolling does not re-reconcile on every bounds change.
pub fn recull_count() -> u64 {
    crate::host::recull_count()
}
