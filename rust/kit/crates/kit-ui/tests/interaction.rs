//! `kit_ui::testing::events`: synthesized clicks (⌘/⇧, double), hover, `DragGesture`, wheel
//! scrolling of a `ScrollView`, `.keyboard_shortcut`, `KeyMonitor` order, typing / Return / Esc in
//! a `TextField` (field editor), and `.drag_source` → `.on_drop` — in a `TestWindow` AND in a
//! titled app-like window parked with `testing::park` and ordered in. After every scenario: the
//! app never became active, no window became key, no window of the process is on a display
//! (window server), no extra window appeared. Main thread (harness = false).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use kit_ui::dnd::{DragItem, DragPayload, DropInfo, DropType};
use kit_ui::events::current_modifiers;
use kit_ui::prelude::*;
use kit_ui::testing::events::Driver;
use kit_ui::testing::{park, pump, TestWindow};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

const SIZE: Size = Size { width: 420.0, height: 560.0 };

#[derive(Default)]
struct Log {
    taps: Cell<u32>,
    tap_mods: RefCell<Vec<Modifiers>>,
    doubles: Cell<u32>,
    presses: Cell<u32>,
    hover: RefCell<Vec<bool>>,
    drag_changed: Cell<u32>,
    drag_end: Cell<Option<Size>>,
    shortcut: Cell<u32>,
    monitor_order: RefCell<Vec<&'static str>>,
    submits: Cell<u32>,
    escapes: Cell<u32>,
    drops: RefCell<Vec<DropInfo>>,
    drop_hover: RefCell<Vec<bool>>,
    row_taps: Cell<u32>,
}

struct Ui {
    host: Host,
    log: Rc<Log>,
    text: State<String>,
    _monitors: Vec<KeyMonitor>,
}

fn ui() -> Ui {
    let log = Rc::new(Log::default());
    let text = State::new(String::new());
    let (l, t) = (log.clone(), text.clone());
    let host = Host::new(move || {
        let (l1, l2, l3, l4, l5, l6, l7, l8, l9, l10, l11) = (l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone(), l.clone());
        let rows: Vec<View> = (0..40).map(|i| Text::new(format!("Row {i}")).frame(FrameSpec::fixed(200.0, 30.0)).into_view()).collect();
        VStack::new(views![
            Text::new("Tap").on_tap(move || {
                l1.taps.set(l1.taps.get() + 1);
                l1.tap_mods.borrow_mut().push(current_modifiers());
            }),
            Text::new("Double").on_tap_count(2, move || l2.doubles.set(l2.doubles.get() + 1)),
            Button::new(move || l3.presses.set(l3.presses.get() + 1), Text::new("Press")),
            Text::new("Hover").on_hover(move |h| l4.hover.borrow_mut().push(h)),
            Rectangle::new()
                .fill(Color::hex("#336699"))
                .frame(FrameSpec::fixed(200.0, 40.0))
                .gesture(DragGesture::new().on_changed(move |_| l5.drag_changed.set(l5.drag_changed.get() + 1)).on_ended(move |v| l6.drag_end.set(Some(v.translation))))
                .id("drag"),
            ScrollView::vertical(VStack::new(rows).spacing(0.0)).frame(FrameSpec::fixed(220.0, 120.0)).id("scroll"),
            TextField::new("Message", t.binding())
                .on_submit(move || l7.submits.set(l7.submits.get() + 1))
                .on_key_press(Key::Escape, move || {
                    l8.escapes.set(l8.escapes.get() + 1);
                    KeyPressResult::Handled
                })
                .frame(FrameSpec::fixed(200.0, 24.0))
                .id("field"),
            Button::new(move || l9.shortcut.set(l9.shortcut.get() + 1), Text::new("Shortcut")).keyboard_shortcut(KeyEquivalent::Char('k'), Modifiers::COMMAND),
            HStack::new(views![
                Text::new("Note row")
                    .frame(FrameSpec::fixed(120.0, 28.0))
                    .background(Color::hex("#884422"))
                    .on_tap(move || l10.row_taps.set(l10.row_taps.get() + 1))
                    .drag_source(|| DragPayload::single(DragItem::object("notes/a.md").with_file("/tmp/kit-dnd-a.md")))
                    .id("row"),
                Rectangle::new()
                    .fill(Color::hex("#225522"))
                    .frame(FrameSpec::fixed(160.0, 60.0))
                    .on_drop(&[DropType::Object, DropType::FileUrl], move |info| {
                        l11.drops.borrow_mut().push(info);
                        true
                    })
                    .on_drop_hover({
                        let l = l.clone();
                        move |h| l.drop_hover.borrow_mut().push(h)
                    })
                    .id("zone"),
            ])
            .spacing(20.0),
        ])
        .spacing(8.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    });
    let (la, lb, lc) = (log.clone(), log.clone(), log.clone());
    // AppKit's order: registration order, the first swallowing monitor stops the rest.
    let monitors = vec![
        KeyMonitor::local_key_down(move |e| {
            if e.chars_ignoring_modifiers == "j" {
                la.monitor_order.borrow_mut().push("first");
            }
            false
        }),
        KeyMonitor::local_key_down(move |e| {
            if e.chars_ignoring_modifiers == "j" {
                lb.monitor_order.borrow_mut().push("second");
                return true;
            }
            false
        }),
        KeyMonitor::local_key_down(move |e| {
            if e.chars_ignoring_modifiers == "j" {
                lc.monitor_order.borrow_mut().push("third");
            }
            false
        }),
    ];
    Ui { host, log, text, _monitors: monitors }
}

fn center(r: Rect) -> Point {
    Point::new(r.mid_x(), r.mid_y())
}

/// The app never activates, nothing is key, nothing of ours is on a display, no new windows.
fn guard(step: &str, windows: usize) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    assert!(!app.isActive(), "{step}: the app became active");
    assert!(app.keyWindow().is_none(), "{step}: a window became key");
    let all = app.windows();
    for w in all.iter() {
        assert!(!w.isKeyWindow() || w.class().name().to_string_lossy() == "KitUITestWindow", "{step}: {} is key", w.class().name().to_string_lossy());
        if let Some(ws) = park::ws_window(w.windowNumber()) {
            assert!(!ws.on_a_display(), "{step}: window {} on a display: {ws:?}", w.class().name().to_string_lossy());
        }
    }
    // Focusing a field makes TextInputUI create its input-source indicator window
    // (`TUINSWindow`): allowed while it is never shown, never key and unknown to the window server.
    for w in all.iter().skip(windows) {
        let class = w.class().name().to_string_lossy().into_owned();
        let ws = park::ws_window(w.windowNumber());
        assert!(class == "TUINSWindow" && !w.isVisible() && ws.is_none_or(|ws| !ws.onscreen), "{step}: window appeared: {class} visible={} ws={ws:?}", w.isVisible());
    }
}

fn scenario(name: &str, d: &Driver, u: &Ui, windows: usize, passed: &mut u32) {
    let h = &u.host;
    let log = &u.log;
    let mut step = |s: &str| {
        pump(0.02);
        guard(&format!("{name}/{s}"), windows);
        println!("test {name}::{s} ... ok");
        *passed += 1;
    };

    // Clicks, modifiers, double click, buttons.
    let tap = center(h.frame_of_text("Tap").expect("Tap"));
    let t0 = Instant::now();
    d.click(tap);
    let click_us = t0.elapsed().as_micros();
    d.click_with(tap, Modifiers::COMMAND);
    d.click_with(tap, Modifiers::SHIFT);
    assert_eq!(log.taps.get(), 3);
    assert_eq!(*log.tap_mods.borrow(), vec![Modifiers::NONE, Modifiers::COMMAND, Modifiers::SHIFT]);
    assert_eq!(current_modifiers(), Modifiers::NONE, "dispatch modifiers leak after the event");
    println!("  click dispatch {click_us} µs");
    step("click_modifiers");

    d.double_click(center(h.frame_of_text("Double").unwrap()));
    assert_eq!(log.doubles.get(), 1);
    d.click(center(h.frame_of_text("Press").unwrap()));
    assert_eq!(log.presses.get(), 1);
    step("double_click_button");

    // Hover in and out.
    d.move_to(center(h.frame_of_text("Hover").unwrap()));
    d.move_to(Point::new(400.0, 545.0));
    assert_eq!(*log.hover.borrow(), vec![true, false]);
    step("hover");

    // DragGesture (min distance 10).
    let r = h.frame_of_id("drag").unwrap();
    d.drag(center(r), Point::new(r.mid_x() + 60.0, r.mid_y() + 5.0), 6);
    assert!(log.drag_changed.get() >= 5, "on_changed {}", log.drag_changed.get());
    assert_eq!(log.drag_end.get(), Some(Size::new(60.0, 5.0)));
    step("drag_gesture");

    // Wheel scrolling of a ScrollView document.
    let before = h.frame_of_text("Row 10").unwrap();
    assert!(d.scroll(center(h.frame_of_id("scroll").unwrap()), 0.0, 150.0));
    pump(0.3);
    h.render_now();
    let after = h.frame_of_text("Row 10").unwrap();
    assert!((before.min_y() - after.min_y() - 150.0).abs() < 1.0, "scrolled {} (want 150)", before.min_y() - after.min_y());
    assert!(!d.scroll(tap, 0.0, 10.0), "nothing scrollable under Tap");
    step("scroll");

    // Shortcut + monitors without focus (the window is never key).
    assert!(d.key('k', Modifiers::COMMAND));
    assert_eq!(log.shortcut.get(), 1);
    assert!(!d.key('x', Modifiers::COMMAND), "unhandled ⌘X must not reach keyDown / the menu");
    assert!(d.key('j', Modifiers::NONE));
    assert_eq!(*log.monitor_order.borrow(), vec!["first", "second"]);
    step("shortcut_monitors");

    // TextField: focus via makeFirstResponder, type, Return → on_submit, Esc → on_key_press.
    let field = center(h.frame_of_id("field").unwrap());
    assert!(d.focus_text_field_at(field));
    assert_eq!(d.first_responder_class().as_deref(), Some("NSTextView"), "field editor");
    assert!(!kit_ui::events::first_responder_is_text(), "outside a dispatch there is no key window");
    assert!(d.type_text("hello"));
    assert_eq!(u.text.get(), "hello");
    assert!(d.key('!', Modifiers::NONE));
    assert_eq!(u.text.get(), "hello!", "plain key through the field editor's keyDown");
    assert!(d.key(Key::Return, Modifiers::NONE));
    assert_eq!(log.submits.get(), 1);
    assert!(d.key(Key::Escape, Modifiers::NONE));
    assert_eq!(log.escapes.get(), 1);
    assert!(d.key('k', Modifiers::COMMAND), "shortcuts fire while a field edits");
    assert_eq!(log.shortcut.get(), 2);
    assert!(d.resign_focus());
    u.text.set(String::new());
    h.render_now();
    step("text_field");

    // drag_source → on_drop (synthesized session), small moves stay a tap.
    let row = h.frame_of_id("row").unwrap();
    let zone = h.frame_of_id("zone").unwrap();
    d.drag(center(row), Point::new(row.mid_x() + 2.0, row.mid_y()), 2);
    assert_eq!(log.row_taps.get(), 1, "a 2 pt move is still a tap");
    let t0 = Instant::now();
    d.mouse(objc2_app_kit::NSEventType::LeftMouseDown, center(row), Modifiers::NONE);
    d.mouse(objc2_app_kit::NSEventType::LeftMouseDragged, Point::new(row.mid_x() + 6.0, row.mid_y()), Modifiers::NONE);
    let start_us = t0.elapsed().as_micros();
    for i in 1..=4 {
        let t = i as f64 / 4.0;
        let p = Point::new(row.mid_x() + (zone.mid_x() - row.mid_x()) * t, row.mid_y() + (zone.mid_y() - row.mid_y()) * t);
        d.mouse(objc2_app_kit::NSEventType::LeftMouseDragged, p, Modifiers::NONE);
    }
    assert_eq!(log.drop_hover.borrow().last(), Some(&true), "hover while over the zone");
    d.mouse(objc2_app_kit::NSEventType::LeftMouseUp, center(zone), Modifiers::NONE);
    println!("  drag start (payload + snapshot + pasteboard) {start_us} µs");
    assert_eq!(log.row_taps.get(), 1, "a drag is not a tap");
    let drops = log.drops.borrow().clone();
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].payload.objects(), vec!["notes/a.md"]);
    assert_eq!(drops[0].payload.files(), vec![std::path::Path::new("/tmp/kit-dnd-a.md")]);
    assert!((drops[0].location.x - zone.width() / 2.0).abs() < 0.5 && (drops[0].location.y - zone.height() / 2.0).abs() < 0.5, "{:?}", drops[0].location);
    assert_eq!(*log.drop_hover.borrow(), vec![true, false]);
    let report = d.last_drag().unwrap();
    assert!(report.dropped);
    assert_eq!(report.destination.as_deref(), Some("KitUIHostView"));
    assert_eq!(report.image_size, Some(Size::new(row.width(), row.height())));
    // The drag image path (`cacheDisplayInRect:`) renders the layer-drawn row: its background.
    let view = h.ns_view();
    let r = NSRect::new(NSPoint::new(row.min_x(), row.min_y()), NSSize::new(row.width(), row.height()));
    let rep = view.bitmapImageRepForCachingDisplayInRect(r).unwrap();
    view.cacheDisplayInRect_toBitmapImageRep(r, &rep);
    let c = rep.colorAtX_y(2, 2).unwrap();
    let (mut red, mut green, mut blue, mut alpha) = (0.0, 0.0, 0.0, 0.0);
    unsafe { c.getRed_green_blue_alpha(&mut red, &mut green, &mut blue, &mut alpha) };
    assert!(alpha > 0.99 && red > green && green > blue && (red - 0x88 as f64 / 255.0).abs() < 0.08, "drag image pixel {red} {green} {blue} {alpha}");
    step("drag_source_on_drop");

    // External payloads: Finder file accepted, plain text refused.
    assert!(d.drop_payload(center(zone), &DragPayload::single(DragItem::file("/tmp/kit-dnd-b.md"))));
    assert_eq!(log.drops.borrow().last().unwrap().payload.files(), vec![std::path::Path::new("/tmp/kit-dnd-b.md")]);
    assert!(!d.drop_payload(center(zone), &DragPayload::single(DragItem::text("hi"))));
    d.drag_payload_to(center(zone), &DragPayload::single(DragItem::object("x")));
    d.drag_payload_to(tap, &DragPayload::default());
    d.cancel_drag();
    assert_eq!(log.drops.borrow().len(), 2);
    assert_eq!(log.drop_hover.borrow().iter().filter(|h| **h).count(), log.drop_hover.borrow().iter().filter(|h| !**h).count(), "balanced hover");
    step("external_drop");
}

fn main() {
    let mtm = MainThreadMarker::new().expect("run with harness = false (main thread)");
    let app = NSApplication::sharedApplication(mtm);
    let mut passed = 0;

    // 1. TestWindow (never ordered in, never key).
    {
        let u = ui();
        let w = TestWindow::new(&u.host, SIZE);
        let windows = app.windows().len();
        scenario("test_window", w.driver(), &u, windows, &mut passed);
        // TestWindow convenience API delegates to the same driver.
        let tap = center(u.host.frame_of_text("Tap").unwrap());
        w.click_with(tap, Modifiers::OPTION);
        assert_eq!(u.log.tap_mods.borrow().last(), Some(&Modifiers::OPTION));
        assert!(w.key('k', Modifiers::COMMAND));
        assert!(!w.type_text("x"), "no text first responder");
        println!("test test_window::convenience ... ok");
        passed += 1;
        u.host.close();
    }

    // 2. A titled app window, parked and ordered in like a QA run.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    {
        let u = ui();
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable | NSWindowStyleMask::FullSizeContentView;
        // SAFETY: designated initializer with valid arguments.
        let w = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(SIZE.width, SIZE.height)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the test keeps its own strong reference.
        unsafe { w.setReleasedWhenClosed(false) };
        park::park(&w).expect("park");
        w.setContentView(Some(&u.host.ns_view()));
        w.orderBack(None);
        u.host.render_now();
        pump(0.05);
        let windows = app.windows().len();
        let d = Driver::new(&w);
        scenario("parked_window", &d, &u, windows, &mut passed);
        drop(d);
        park::unpark(&w).expect("unpark");
        u.host.close();
        w.close();
    }
    assert_eq!(kit_ui::guard::contained_panics(), 0, "contained panics");
    println!("\ntest result: ok. {passed} passed; 0 failed");
}
