//! `Text` links and scroll observation: `.on_open_link` (click without drag → href + modifiers,
//! nearest handler wins, never starts a `.text_selection`, no handler = plain selectable text),
//! pointing-hand cursor and `.link_help` tooltip over link spans, `.link_color` in snapshots, and
//! `ScrollView::on_scroll` (programmatic scroll, wheel scroll without a re-render, content growth).
//! Offscreen `TestWindow` (never shown, never key); main thread (harness = false).

use std::cell::RefCell;
use std::rc::Rc;

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use objc2::rc::Retained;
use objc2_app_kit::{NSCursor, NSEventType};

const SIZE: Size = Size { width: 420.0, height: 320.0 };

fn center(r: Rect) -> Point {
    Point::new(r.mid_x(), r.mid_y())
}

fn is_pointing_hand() -> bool {
    Retained::as_ptr(&NSCursor::currentCursor()) == Retained::as_ptr(&NSCursor::pointingHandCursor())
}

#[derive(Default)]
struct Opened {
    inner: RefCell<Vec<(String, Modifiers)>>,
    outer: RefCell<Vec<(String, Modifiers)>>,
}

fn links() {
    let opened = Rc::new(Opened::default());
    let o = opened.clone();
    let host = Host::new(move || {
        let (oi, oo) = (o.clone(), o.clone());
        let font = Font::system(16.0, FontWeight::Regular);
        VStack::new(views![
            VStack::new(views![
                Text::markdown_inline("Open [first note](note://a.md) here")
                    .font(font.clone())
                    .text_selection(true)
                    .on_open_link(move |href, m| oi.inner.borrow_mut().push((href.to_string(), m))),
                Text::markdown_inline("Then [second](note://b.md) and **more**").font(font.clone()).text_selection(true),
                Text::new("Plain selectable words").font(font.clone()).text_selection(true),
            ])
            .alignment(HAlign::Leading)
            .on_open_link(move |href, m| oo.outer.borrow_mut().push((href.to_string(), m)))
            .link_help(|href| href.strip_prefix("note://").map(|p| format!("Open {p}"))),
            Text::markdown_inline("No [handler](note://c.md) text").font(font).text_selection(true),
        ])
        .alignment(HAlign::Leading)
        .spacing(12.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    });
    let w = TestWindow::new(&host, SIZE);
    let d = w.driver();
    let view = host.ns_view();
    let a = center(host.frames_of_link("note://a.md")[0]);
    let b = center(host.frames_of_link("note://b.md")[0]);
    let c = center(host.frames_of_link("note://c.md")[0]);
    let plain = host.frame_of_text("Plain selectable words").unwrap();

    // Click → nearest handler with href + modifiers; no selection started.
    w.click(a);
    assert_eq!(*opened.inner.borrow(), vec![("note://a.md".to_string(), Modifiers::NONE)]);
    assert!(opened.outer.borrow().is_empty(), "the nearest handler wins");
    assert!(!view.acceptsFirstResponder(), "a link click starts no text selection");
    w.click_with(b, Modifiers::COMMAND);
    assert_eq!(*opened.outer.borrow(), vec![("note://b.md".to_string(), Modifiers::COMMAND)]);
    println!("test links::click ... ok");

    // Dragging off the link (or releasing elsewhere) opens nothing and selects nothing.
    d.drag(b, Point::new(plain.mid_x(), plain.mid_y()), 4);
    assert_eq!(opened.outer.borrow().len(), 1);
    assert!(!view.acceptsFirstResponder());
    println!("test links::drag_cancels ... ok");

    // Non-link text keeps `.text_selection`: a drag selects.
    d.drag(Point::new(plain.min_x() + 2.0, plain.mid_y()), Point::new(plain.max_x() - 2.0, plain.mid_y()), 4);
    assert!(view.acceptsFirstResponder(), "plain text selection still works");
    // Text next to a link inside the same Text also selects.
    let b_text = host.frames_of_text("Then second and more").first().copied().unwrap();
    w.mouse(NSEventType::LeftMouseDown, Point::new(b_text.max_x() - 3.0, b_text.mid_y()));
    assert!(view.acceptsFirstResponder());
    w.mouse(NSEventType::LeftMouseUp, Point::new(b_text.max_x() - 3.0, b_text.mid_y()));
    assert_eq!(opened.outer.borrow().len(), 1);
    // No handler in scope: the link is plain selectable text (no open, selection starts).
    w.click(c);
    assert!(view.acceptsFirstResponder());
    assert_eq!(opened.inner.borrow().len() + opened.outer.borrow().len(), 2);
    println!("test links::selection ... ok");

    // Hover: pointing hand over a link span (balanced), tooltip from `.link_help`.
    d.move_to(a);
    assert!(is_pointing_hand(), "pointing hand over a link");
    assert_eq!(host.tooltip_at(a).as_deref(), Some("Open a.md"));
    d.move_to(center(plain));
    assert!(!is_pointing_hand(), "cursor popped off the link");
    assert_eq!(host.tooltip_at(center(plain)), None);
    d.move_to(b);
    assert!(is_pointing_hand());
    assert_eq!(host.tooltip_at(b).as_deref(), Some("Open b.md"));
    d.move_to(c);
    assert!(!is_pointing_hand(), "no handler → no pointing hand");
    assert_eq!(host.tooltip_at(c), None, "no .link_help in scope");
    d.move_to(Point::new(SIZE.width - 5.0, SIZE.height - 5.0));
    println!("test links::hover ... ok");
    host.close();
}

/// Pixels that are clearly red / clearly blue (premultiplied RGBA8).
fn red_blue(img: &RgbaImage) -> (usize, usize) {
    let (mut red, mut blue) = (0, 0);
    for px in img.data.as_chunks::<4>().0 {
        let (r, g, b, a) = (px[0] as i32, px[1] as i32, px[2] as i32, px[3] as i32);
        if a < 128 {
            continue;
        }
        if r > 150 && g < 80 && b < 80 {
            red += 1;
        }
        if b > 150 && r < 100 {
            blue += 1;
        }
    }
    (red, blue)
}

fn link_color() {
    let text = || Text::markdown_inline("[Linked words](note://a.md)").font(Font::system(28.0, FontWeight::Bold));
    let opts = SnapshotOptions::default();
    let tinted = snapshot(text().link_color(Color::hex("#FF0000")), &opts).expect("snapshot");
    let (red, blue) = red_blue(&tinted);
    assert!(red > 100 && blue == 0, "link drawn in the .link_color: red {red}, blue {blue}");
    let default = snapshot(text(), &opts).expect("snapshot");
    let (red, blue) = red_blue(&default);
    assert!(blue > 100 && red == 0, "default link colour is the system blue: red {red}, blue {blue}");
    // Non-link spans keep the foreground.
    let plain = snapshot(Text::markdown_inline("Plain words").font(Font::system(28.0, FontWeight::Bold)).link_color(Color::hex("#FF0000")), &opts).expect("snapshot");
    assert_eq!(red_blue(&plain).0, 0);
    println!("test links::link_color ... ok");
}

fn on_scroll() {
    let rows = State::new(10usize);
    let geos: Rc<RefCell<Vec<ScrollGeometry>>> = Rc::default();
    let proxy = ScrollProxy::new();
    let (r, g, p) = (rows.clone(), geos.clone(), proxy.clone());
    let host = Host::new(move || {
        let g = g.clone();
        let items: Vec<View> = (0..r.get()).map(|i| Rectangle::new().fill(Color::hex("#336699")).frame(FrameSpec::fixed(200.0, 30.0)).id(i).into_view()).collect();
        ScrollView::vertical(VStack::new(items).spacing(0.0))
            .reader(&p)
            .on_scroll(move |geo| g.borrow_mut().push(geo))
            .frame(FrameSpec::fixed(200.0, 200.0))
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    });
    let w = TestWindow::new(&host, SIZE);
    w.pump(0.05);
    let first = *geos.borrow().last().expect("initial geometry reported");
    assert_eq!(first, ScrollGeometry { offset: Point::ZERO, content_size: Size::new(200.0, 300.0), visible_size: Size::new(200.0, 200.0) });
    let n = geos.borrow().len();
    w.pump(0.05);
    assert_eq!(geos.borrow().len(), n, "no report without a change");

    // Programmatic scroll (ScrollViewReader).
    proxy.scroll_to(9usize, Some(UnitPoint::BOTTOM));
    w.pump(0.05);
    assert_eq!(geos.borrow().last().unwrap().offset, Point::new(0.0, 100.0));

    // Content growth after a layout.
    rows.set(20);
    w.pump(0.05);
    let g = *geos.borrow().last().unwrap();
    assert_eq!(g.content_size, Size::new(200.0, 600.0));
    assert_eq!(g.offset.y, 100.0);
    println!("test on_scroll::programmatic_and_growth ... ok");

    // Wheel scroll: reported from the bounds-change observer, never re-renders by itself.
    let before = geos.borrow().len();
    kit_ui::host::record_render_stats(true);
    assert!(w.driver().scroll(Point::new(100.0, 100.0), 0.0, 60.0));
    w.pump(0.3);
    let renders = kit_ui::host::take_render_stats().len();
    kit_ui::host::record_render_stats(false);
    assert!(geos.borrow().len() > before, "wheel scroll reported");
    assert!(geos.borrow().last().unwrap().offset.y > 100.0);
    assert_eq!(renders, 0, "on_scroll alone never re-renders");
    println!("test on_scroll::wheel_no_render ... ok");
    host.close();
}

/// `Host::truncated_texts`: width, `line_limit` and height cuts are reported with the full
/// string; fitting texts are not; scroll documents are walked at their current offset.
fn truncation() {
    let long = "A sentence that is much too long to fit into a narrow column of text";
    let width = State::new(120.0f64);
    let proxy = ScrollProxy::new();
    let (w8, p) = (width.clone(), proxy.clone());
    let host = Host::new(move || {
        let font = Font::system(13.0, FontWeight::Regular);
        let w = w8.get();
        VStack::new(views![
            Text::new("Fits").font(font.clone()),
            Text::new(long).font(font.clone()).line_limit(Some(1)).frame(FrameSpec::new().width(w)),
            Text::new(long).font(font.clone()).line_limit(Some(2)).frame(FrameSpec::new().width(w)),
            Text::new(long).font(font.clone()).frame(FrameSpec::fixed(w, 20.0)),
            Text::new("Wraps onto lines without any cut").font(font.clone()).frame(FrameSpec::new().width(w)).fixed_size_axes(false, true),
            ScrollView::vertical(VStack::new(views![
                Rectangle::new().fill(Color::hex("#336699")).frame(FrameSpec::fixed(200.0, 150.0)),
                Text::new("Scrolled cut text inside").font(font.clone()).line_limit(Some(1)).frame(FrameSpec::new().width(60.0)).id("cut"),
            ]).spacing(0.0))
            .reader(&p)
            .frame(FrameSpec::fixed(200.0, 100.0)),
        ])
        .alignment(HAlign::Leading)
        .spacing(4.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    });
    let w = TestWindow::new(&host, Size::new(420.0, 420.0));
    w.pump(0.05);
    let cut = host.truncated_texts();
    let names: Vec<&str> = cut.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(names, vec![long, long, long, "Scrolled cut text inside"], "width, line_limit, height and scroll-document cuts");
    for (s, r) in &cut[..3] {
        assert_eq!(host.frames_of_text(s).len(), 3);
        assert!(r.width() <= 120.0 + 1e-6, "frame within the proposal: {r:?}");
    }
    // Scroll documents at their current offset (like the other probes).
    let before = cut[3].1;
    proxy.scroll_to("cut", Some(UnitPoint::BOTTOM));
    w.pump(0.05);
    let after = host.truncated_texts()[3].1;
    assert!(after.min_y() < before.min_y(), "scroll offset applied: {before:?} → {after:?}");
    // Wide enough: nothing in the main column is cut any more.
    width.set(2000.0);
    w.pump(0.05);
    let names: Vec<String> = host.truncated_texts().into_iter().map(|(s, _)| s).collect();
    assert_eq!(names, vec!["Scrolled cut text inside".to_string()]);
    println!("test probes::truncated_texts ... ok");
    host.close();
}

/// The worker never touches a host or the window system. Main must receive
/// the same text metrics, visible glyphs and unabridged label as normal Text.
fn prepared_labels() {
    use kit_ui::text::PreparedLine;
    for (scale, scheme) in [(1.0, ColorScheme::Light), (2.0, ColorScheme::Dark)] {
        let fg = Color::hex("#A288E2");
        for (text, mode, width) in [
            ("Проект «Январь» / Meetings", TruncationMode::Tail, 325.0),
            ("папка/вложенные папки/материалы/отчёт", TruncationMode::Middle, 120.0),
            ("🌱 Привет, мир! Работа с заметками", TruncationMode::Tail, 154.0),
        ] {
            let prepared = std::thread::spawn(move || objc2::rc::autoreleasepool(|_| {
                PreparedLine::prepare(text, Font::system(13.5, FontWeight::Regular), fg, scheme, width, scale, mode).unwrap()
            })).join().unwrap();
            let opts = SnapshotOptions { proposal: Some(Size::new(width, 24.0)), scale, color_scheme: scheme, time: None };
            let plain = Text::new(text).font(Font::system(13.5, FontWeight::Regular)).foreground(fg).line_limit(Some(1)).truncation_mode(mode);
            let ordinary = snapshot(plain, &opts).unwrap();
            let label = prepared.into_view();
            let actual = snapshot(label.clone(), &opts).unwrap();
            assert_eq!((actual.width, actual.height), (ordinary.width, ordinary.height));
            let max_diff = actual.data.iter().zip(&ordinary.data).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(max_diff <= 3, "prepared {text:?} @{scale} differs by {max_diff}");
            let host = Host::new(move || label.clone());
            let w = TestWindow::new(&host, SIZE);
            w.pump(0.02);
            assert!(host.frame_of_text(text).is_some());
            assert_eq!(host.truncated_texts().len(), usize::from(width < 325.0));
            host.close();
        }
    }
    println!("test probes::prepared_labels ... ok");
}

/// The real cursor follows the foreground control. The outer scroll view
/// and its nested document must never leave two hand cursors on the stack.
fn action_cursors() {
    use kit_ui::testing::cursor_is;
    let disabled = State::new(false);
    let overlay = State::new(false);
    let (d, o) = (disabled.clone(), overlay.clone());
    let host = Host::new(move || {
        let nested = ScrollView::vertical(VStack::new(views![
            Button::new(|| {}, Text::new("Nested button")).button_style(ButtonStyle::Plain),
            Text::new("Resize here").cursor(Cursor::ResizeLeftRight),
            Text::new("Overridden").cursor(Cursor::OpenHand),
        ]).spacing(10.0))
        .frame(FrameSpec::fixed(195.0, 130.0));
        let column = VStack::new(views![
            Button::new(|| {}, Text::new("Action")).button_style(ButtonStyle::Plain).disabled(d.get()),
            Button::new(|| {}, Text::new("Disabled")).button_style(ButtonStyle::Plain).disabled(true).cursor(Cursor::PointingHand),
            ScrollView::vertical(nested).frame(FrameSpec::fixed(240.0, 145.0)),
            Text::new("Label"),
        ]).spacing(9.0);
        ZStack::new(views![
            column,
            o.get().then(|| Color::CLEAR.into_view().content_shape(Rectangle::new()).on_tap(|| {})),
        ]).into_view()
    });
    let w = TestWindow::new(&host, SIZE);
    let hover = |s: &str, cursor: Cursor| {
        let p = center(host.frame_of_text(s).unwrap());
        w.driver().move_to(p);
        assert!(cursor_is(cursor), "cursor over {s} should be {cursor:?}");
    };
    hover("Action", Cursor::PointingHand);
    disabled.set(true);
    kit_ui::render_now();
    assert!(cursor_is(Cursor::Arrow), "disabled without moving");
    disabled.set(false);
    kit_ui::render_now();
    assert!(is_pointing_hand(), "re-enabled without moving");
    hover("Disabled", Cursor::Arrow);
    hover("Nested button", Cursor::PointingHand);
    overlay.set(true);
    kit_ui::render_now();
    assert!(cursor_is(Cursor::Arrow), "no hand through a modal backdrop");
    overlay.set(false);
    kit_ui::render_now();
    assert!(is_pointing_hand(), "hand restored after dismiss");
    hover("Resize here", Cursor::ResizeLeftRight);
    hover("Overridden", Cursor::OpenHand);
    hover("Label", Cursor::Arrow);
    hover("Nested button", Cursor::PointingHand);
    host.close();
    assert!(cursor_is(Cursor::Arrow), "no hand left after closing the host");
    println!("test controls::cursors ... ok");
}

fn main() {
    let _ = objc2::MainThreadMarker::new().expect("run with harness = false (main thread)");
    links();
    action_cursors();
    link_color();
    on_scroll();
    truncation();
    prepared_labels();
    println!("test result: ok. 10 passed");
}
