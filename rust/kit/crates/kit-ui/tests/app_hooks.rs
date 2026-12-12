//! App-level hooks on the main thread, all offscreen: the app delegate's `application:openURLs:`
//! (queued until `on_launch` returns), the `MenuBarExtra(.window)` status panel (built and parked
//! with a fake anchor — no `NSStatusItem` ever reaches the menu bar), and `WKURLSchemeHandler`
//! round trips (bytes, MIME, 404, a large body answered from a worker, a cancelled task). The app
//! is `Prohibited` and never activated; the panel is parked before it is ever ordered in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use kit_ui::appkit::app::{AppCallbacks, AppDelegate};
use kit_ui::appkit::status_panel::{panel_origin, status_panel_corner_radius, uses_glass_design, PanelAnchor, StatusPanel};
use kit_ui::appkit::webview::{SchemeResponder, WebViewConfig, WebViewController};
use kit_ui::prelude::*;
use kit_ui::testing::park;
use kit_ui::testing::pump;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSImage, NSWindow, NSWindowStyleMask};
use objc2_foundation::{ns_string, NSArray, NSEdgeInsets, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSString, NSURL};

fn main() {
    let mtm = MainThreadMarker::new().expect("run with harness = false (main thread)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let mut passed = 0;
    for (name, f) in [
        ("open_urls_queue_until_launch", open_urls_queue_until_launch as fn()),
        ("status_panel_parked", status_panel_parked),
        ("scheme_handler_round_trips", scheme_handler_round_trips),
    ] {
        f();
        println!("test {name} ... ok");
        passed += 1;
    }
    println!("\ntest result: ok. {passed} passed; 0 failed");
}

fn urls(list: &[&str]) -> Retained<NSArray<NSURL>> {
    let v: Vec<Retained<NSURL>> = list.iter().map(|s| NSURL::URLWithString(&NSString::from_str(s)).expect("valid URL")).collect();
    NSArray::from_retained_slice(&v)
}

fn open_urls_queue_until_launch() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    // The delegate is only reachable from `on_launch` through this slot (URL arriving mid-launch).
    let slot: Rc<RefCell<Option<Retained<AppDelegate>>>> = Rc::default();
    let cb = AppCallbacks {
        open_urls: Some(Box::new({
            let log = log.clone();
            move |u: Vec<String>| log.borrow_mut().push(format!("urls:{}", u.join(",")))
        })),
        ..Default::default()
    };
    let d = AppDelegate::new(
        {
            let log = log.clone();
            let slot = slot.clone();
            let app = app.clone();
            move || {
                log.borrow_mut().push("launch".into());
                let d = slot.borrow().clone().unwrap();
                // SAFETY: the delegate method with an NSApplication and an NSArray<NSURL>.
                let _: () = unsafe { msg_send![&*d, application: &*app, openURLs: &*urls(&["sage://open?path=%2Ftmp%2Fb.md"])] };
                log.borrow_mut().push("launch end".into());
            }
        },
        cb,
    );
    *slot.borrow_mut() = Some(d.clone());
    // Cold start via a link: AppKit may deliver the URL before didFinishLaunching.
    let _: () = unsafe { msg_send![&*d, application: &*app, openURLs: &*urls(&["sage://open?path=%2Ftmp%2Fa%20b.md&root=%2Ftmp"])] };
    assert!(log.borrow().is_empty(), "delivered before launch: {:?}", log.borrow());
    let n = unsafe { NSNotification::notificationWithName_object(ns_string!("NSApplicationDidFinishLaunchingNotification"), None) };
    let _: () = unsafe { msg_send![&*d, applicationDidFinishLaunching: &*n] };
    assert_eq!(
        *log.borrow(),
        ["launch", "launch end", "urls:sage://open?path=%2Ftmp%2Fa%20b.md&root=%2Ftmp,sage://open?path=%2Ftmp%2Fb.md"],
        "queued URLs arrive once, in order, after on_launch"
    );
    let _: () = unsafe { msg_send![&*d, application: &*app, openURLs: &*urls(&["sage://open?path=%2Fc"])] };
    assert_eq!(log.borrow().last().unwrap(), "urls:sage://open?path=%2Fc", "after launch: delivered at once");
    assert_eq!(log.borrow().len(), 4);
    slot.borrow_mut().take();
}

/// Pumps the main run loop until `done()` or `secs` elapse.
fn pump_until(secs: f64, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < secs {
        if done() {
            return true;
        }
        pump(0.02);
    }
    done()
}

fn status_panel_parked() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let ready = State::new(false);
    let host = Host::new({
        let ready = ready.clone();
        move || {
            let rows = if ready.get() { 4 } else { 1 };
            VStack::new((0..rows).map(|i| Text::new(format!("Row {i}")).frame(FrameSpec::fixed(266.0, 30.0)).into_view()).collect())
                .spacing(0.0)
                .padding(7.0)
                .frame(FrameSpec::new().width(280.0))
                .background(Color::hex("#202024"))
        }
    });
    // A fake status item slot: 30×24 at x 1000 in the menu bar of a 1512×982 screen.
    let anchor = PanelAnchor {
        rect: NSRect::new(NSPoint::new(1000.0, 958.0), NSSize::new(30.0, 24.0)),
        screen: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1512.0, 982.0)),
        window_number: 424_242,
    };
    let panel = StatusPanel::new(host.clone(), Size::new(280.0, 100.0), move || Some(anchor));
    let p = panel.ns_panel();
    park::park(p).expect("park");

    // SwiftUI MenuBarExtraWindow configuration (probe: menubarextra-probe/instance.txt).
    assert_eq!(p.styleMask().0, 0x8080, "borderless | nonactivatingPanel | fullSizeContentView");
    assert_eq!(p.level(), 101, "popUpMenu level");
    assert_eq!(p.collectionBehavior().0, 1 << 18, "canJoinAllApplications");
    assert!(p.hasShadow() && !p.isOpaque() && !p.hidesOnDeactivate());
    assert!(!p.canBecomeKeyWindow(), "parked: never key");
    assert!(!p.canBecomeMainWindow());
    let radius = status_panel_corner_radius();
    assert_eq!(panel.corner_radius(), radius);
    assert_eq!(radius, if uses_glass_design() { 16.0 } else { 6.0 });
    let shadow: usize = unsafe { msg_send![p, shadowOptions] };
    assert_eq!(shadow, 0x12);
    let mask: Option<Retained<NSImage>> = unsafe { msg_send![p, _cornerMask] };
    let mask = mask.expect("_cornerMask");
    assert_eq!((mask.size().width, mask.size().height), (2.0 * radius + 1.0, 2.0 * radius + 1.0));
    let insets: NSEdgeInsets = mask.capInsets();
    assert_eq!((insets.top, insets.left, insets.bottom, insets.right), (radius, radius, radius, radius));

    let opens = Rc::new(Cell::new(0));
    let closes = Rc::new(Cell::new(0));
    panel.on_open({
        let o = opens.clone();
        move || o.set(o.get() + 1)
    });
    panel.on_close({
        let c = closes.clone();
        move || c.set(c.get() + 1)
    });

    let check_hidden = |step: &str| {
        assert!(!app.isActive(), "{step}: the app became active");
        assert!(!p.isKeyWindow(), "{step}: the panel became key");
        if let Some(ws) = park::ws_window(p.windowNumber()) {
            assert!(!ws.on_a_display(), "{step}: the window server shows the panel on a display: {ws:?}");
        }
    };
    panel.open();
    assert!(panel.is_open() && opens.get() == 1);
    // Sized to the host's ideal size (one 30 pt row + 2×7 padding, 280 wide), hung 2 pt under the item.
    let f = panel.frame();
    assert_eq!((f.size.width, f.size.height), (280.0, 44.0), "content ideal size");
    let a = panel.anchored_frame().unwrap();
    assert_eq!((a.origin.x, a.origin.y), (1000.0, 958.0 - 44.0 - 2.0));
    assert_eq!(a.origin, panel_origin(anchor.rect, f.size, anchor.screen));
    pump(0.05);
    check_hidden("open");

    // The content grows (rows appear): the panel follows and stays hung from the item.
    ready.set(true);
    host.render_now();
    // Ideal-size changes are reported after the render (next run-loop turn).
    assert!(pump_until(2.0, || panel.frame().size.height != 44.0), "panel never followed the ideal size");
    let f = panel.frame();
    assert_eq!((f.size.width, f.size.height), (280.0, 134.0), "follows the ideal size");
    assert_eq!(panel.anchored_frame().unwrap().origin.y, 958.0 - 134.0 - 2.0);

    // Clicks: in the panel or the item keep it open; anywhere else closes it.
    panel.handle_mouse_down(p.windowNumber());
    panel.handle_mouse_down(anchor.window_number);
    assert!(panel.is_open(), "own/item clicks must not close");
    panel.handle_mouse_down(1);
    assert!(!panel.is_open() && closes.get() == 1, "outside click closes");
    panel.handle_mouse_down(1);
    assert_eq!(closes.get(), 1, "close is idempotent");

    // Esc → cancelOperation: on the window.
    panel.open();
    let _: () = unsafe { msg_send![p, cancelOperation: std::ptr::null::<AnyObject>()] };
    assert!(!panel.is_open() && closes.get() == 2, "Esc closes");

    // App deactivation (the notification AppKit posts; nothing is really deactivated).
    panel.open();
    let center = NSNotificationCenter::defaultCenter();
    unsafe { center.postNotificationName_object(objc2_app_kit::NSApplicationDidResignActiveNotification, Some(&app)) };
    assert!(!panel.is_open() && closes.get() == 3, "deactivation closes");

    // Another window becoming key closes; the panel itself becoming key does not.
    panel.open();
    unsafe { center.postNotificationName_object(objc2_app_kit::NSWindowDidBecomeKeyNotification, Some(p)) };
    assert!(panel.is_open(), "own key notification");
    let other = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-30000.0, -30000.0), NSSize::new(10.0, 10.0)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { other.setReleasedWhenClosed(false) };
    unsafe { center.postNotificationName_object(objc2_app_kit::NSWindowDidBecomeKeyNotification, Some(&other)) };
    assert!(!panel.is_open() && closes.get() == 4, "another key window closes");

    // The button's action.
    panel.toggle();
    assert!(panel.is_open(), "toggle opens");
    let on_space = p.isOnActiveSpace();
    panel.toggle();
    if on_space {
        assert!(!panel.is_open(), "toggle closes");
    } else {
        panel.close();
    }
    check_hidden("toggle");

    // Budget: open ≤ 8 ms main thread (render + placement + ordering + monitors).
    let mut times = Vec::new();
    for _ in 0..30 {
        let t = Instant::now();
        panel.open();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        panel.close();
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
    println!("status panel open: median {median:.3} ms, max {max:.3} ms over {} opens (parked)", times.len());
    assert!(max <= 8.0, "open took {max:.3} ms (> 8 ms budget)");
    check_hidden("bench");

    park::unpark(p).expect("unpark");
    assert!(!p.isVisible());
    drop(panel);
    host.close();
}

const PAGE: &str = r#"<!doctype html><meta charset=utf-8><body><script>
const post = r => window.webkit.messageHandlers.sage.postMessage(r);
const img = src => new Promise(ok => { const i = new Image(); i.onload = () => ok({w: i.naturalWidth, h: i.naturalHeight}); i.onerror = () => ok('error'); i.src = src; });
(async () => {
  const r = {};
  try {
    r.img = await img('kittest://local/img.png');
    r.missingImg = await img('kittest://local/missing.png');
    const b = await (await fetch('kittest://local/img.png')).blob();
    r.fetchImg = {type: b.type, size: b.size};
    r.fetchMissing = await fetch('kittest://local/missing.png').then(x => 'status ' + x.status, () => 'rejected');
    const big = new Uint8Array(await (await fetch('kittest://local/big.bin')).arrayBuffer());
    let sum = 0; for (const x of big) sum = (sum + x) >>> 0;
    r.big = {len: big.length, sum};
    const ac = new AbortController();
    const slow = fetch('kittest://local/slow', {signal: ac.signal}).then(() => 'answered', () => 'aborted');
    setTimeout(() => ac.abort(), 300);
    r.slow = await slow;
  } catch (e) { r.error = String(e); }
  post(r);
})();
</script>"#;

const BIG_LEN: usize = 3 * 1024 * 1024;

fn big_byte(i: usize) -> u8 {
    (i.wrapping_mul(2_654_435_761) >> 13) as u8
}

fn scheme_handler_round_trips() {
    // A real 3×2 PNG from kit's encoder.
    let png_path = std::env::temp_dir().join(format!("kit-ui-scheme-{}.png", std::process::id()));
    RgbaImage { width: 3, height: 2, data: vec![200; 3 * 2 * 4] }.write_png(&png_path).expect("png");
    let png = std::fs::read(&png_path).unwrap();
    let _ = std::fs::remove_file(&png_path);

    let big_off_main = Arc::new(AtomicBool::new(false));
    let slow: Arc<Mutex<Option<SchemeResponder>>> = Arc::default();
    let requests: Rc<RefCell<Vec<String>>> = Rc::default();
    let handler = {
        let (png, big_off_main, slow, requests) = (png.clone(), big_off_main.clone(), slow.clone(), requests.clone());
        move |url: &str, r: SchemeResponder| {
            requests.borrow_mut().push(url.to_owned());
            match url.strip_prefix("kittest://local/").unwrap_or("") {
                "index.html" => r.respond("text/html", PAGE.as_bytes().to_vec()),
                "img.png" => r.respond("image/png", png.clone()),
                "big.bin" => {
                    let off_main = big_off_main.clone();
                    std::thread::spawn(move || {
                        off_main.store(MainThreadMarker::new().is_none(), Ordering::SeqCst);
                        r.respond("application/octet-stream", (0..BIG_LEN).map(big_byte).collect());
                    });
                }
                "slow" => *slow.lock().unwrap() = Some(r),
                _ => r.fail(404),
            }
        }
    };
    let result: Rc<RefCell<Option<serde_json::Value>>> = Rc::default();
    let cfg = WebViewConfig { scheme_handlers: vec![("kittest".into(), Rc::new(handler))], ..Default::default() };
    let web = WebViewController::new(cfg, {
        let result = result.clone();
        move |_name, v| *result.borrow_mut() = Some(v)
    });
    web.load_url("kittest://local/index.html");
    assert!(pump_until(20.0, || result.borrow().is_some()), "page never reported; requests: {:?}", requests.borrow());
    let r = result.borrow().clone().unwrap();
    println!("scheme page result: {r}");
    assert!(r.get("error").is_none(), "page error: {r}");
    assert_eq!(r["img"], serde_json::json!({"w": 3, "h": 2}), "image decoded from the handler's bytes");
    assert_eq!(r["missingImg"], "error", "404 → <img> error");
    assert_eq!(r["fetchImg"], serde_json::json!({"type": "image/png", "size": png.len()}), "bytes + MIME");
    assert_eq!(r["fetchMissing"], "rejected", "404 → fetch rejects (1.1.0's didFailWithError)");
    let sum = (0..BIG_LEN).fold(0u32, |s, i| s.wrapping_add(big_byte(i) as u32));
    assert_eq!(r["big"], serde_json::json!({"len": BIG_LEN, "sum": sum}), "large body answered from a worker");
    assert!(big_off_main.load(Ordering::SeqCst), "big body built off the main thread");
    assert_eq!(r["slow"], "aborted");

    // WebKit stopped the aborted task: the held responder sees it and answering is a no-op.
    let responder = slow.lock().unwrap().take().expect("slow request arrived");
    assert!(pump_until(5.0, || responder.is_cancelled()), "stopURLSchemeTask never reached the responder");
    std::thread::spawn(move || responder.respond("text/plain", b"late".to_vec())).join().unwrap();
    pump(0.2);

    // A multi-MB script converted to an NSString on a worker, evaluated on main.
    let doc = "x".repeat(3_000_000);
    let prepared = std::thread::spawn(move || PreparedJs::new(&format!("{}.length + 1", kit_ui::appkit::webview::js_string(&doc)))).join().unwrap();
    assert!(prepared.len_utf16() > 3_000_000);
    let eval: Rc<RefCell<Option<Result<serde_json::Value, String>>>> = Rc::default();
    web.evaluate_prepared(&prepared, Some(Box::new({
        let eval = eval.clone();
        move |r| *eval.borrow_mut() = Some(r)
    })));
    assert!(pump_until(10.0, || eval.borrow().is_some()), "prepared script never completed");
    assert_eq!(eval.borrow().clone().unwrap(), Ok(serde_json::json!(3_000_001)), "prepared script evaluated");
    drop(web);
    pump(0.1);
}
