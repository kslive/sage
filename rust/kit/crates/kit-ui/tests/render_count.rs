//! One state change = one render pass: replacing a lazy list's results (rows with an SF Symbol,
//! two text lines and a chip button, the scroll view growing to fit them, a spinner-like view
//! leaving with its `on_disappear` resetting its own state), a toggle that removes/inserts a
//! subtree, and typing into a text field each cost exactly one host render — no follow-up pass from
//! the scroll view's lazy window, detached scope state, or native control updates — and an idle
//! window renders nothing. Offscreen, never-shown window; main thread (harness = false).

use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::guard::contained_panics;
use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, pump};

const SIZE: Size = Size { width: 900.0, height: 700.0 };

/// Runs the run loop long enough for any follow-up pass (after-render callbacks, coalesced flushes,
/// scroll bounds notifications) to land.
fn settle() {
    let end = Instant::now() + Duration::from_millis(150);
    while Instant::now() < end {
        pump(0.005);
    }
}

/// Renders caused by `change` (and everything it schedules).
fn renders(change: impl FnOnce()) -> usize {
    settle();
    let _ = take_render_stats();
    change();
    settle();
    take_render_stats().len()
}

/// A stateful spinner stand-in: starts on appear, resets its own state on disappear.
fn spinner() -> View {
    stateful(|scope| {
        let spin = scope.state(|| false);
        let off = spin.clone();
        Rectangle::new()
            .fill(Color::WHITE)
            .frame(FrameSpec::fixed(12.0, 12.0))
            .rotation_effect(Angle::degrees(if spin.get() { 360.0 } else { 0.0 }))
            .on_disappear(move || off.set(false))
    })
}

#[derive(Clone)]
struct Row {
    id: String,
    title: String,
    snippet: String,
}

fn rows(seed: usize, n: usize) -> Rc<[Row]> {
    (0..n).map(|i| Row { id: format!("{seed}/{i}"), title: format!("Result {seed}-{i}"), snippet: format!("snippet {i} of query {seed}") }).collect()
}

fn row(r: &Row) -> View {
    HStack::new(views![
        Image::system("doc.text").font(Font::system(15.0, FontWeight::Regular)).width(22.0),
        VStack::new(views![
            Text::new(&r.title).font(Font::system(13.5, FontWeight::Medium)).line_limit(Some(1)),
            Text::new(&r.snippet).font(Font::system(12.0, FontWeight::Regular)).line_limit(Some(1)),
        ])
        .alignment(HAlign::Leading)
        .spacing(2.0),
        Spacer::new(),
        Button::new(|| {}, Text::new("Folder").padding(4.0)).button_style(ButtonStyle::Plain),
    ])
    .spacing(13.0)
    .padding(11.0)
    .on_hover(|_| {})
}

fn list_results_replace() {
    let loading = State::new(true);
    let results: State<Rc<[Row]>> = State::new(Rc::from(Vec::new()));
    let (l, r) = (loading.clone(), results.clone());
    let host = Host::new(move || {
        let loading = l.get();
        let mut children: Vec<View> = vec![HStack::new(views![Text::new(if loading { "SEARCHING" } else { "RESULTS" }), loading.then(spinner)]).into_view()];
        if loading {
            children.extend((0..4).map(|i| Rectangle::new().fill(Color::WHITE.opacity(0.1)).height(30.0).id(("skeleton", i))));
        } else {
            children.push(ForEach::lazy(r.get(), |x: &Row| x.id.clone(), |x: &Row| row(x).id(x.id.clone())));
        }
        // The list grows from the skeleton's height to the cap in the same pass as its rows.
        let list = LazyVStack::new(children).alignment(HAlign::Leading).spacing(2.0);
        ScrollView::vertical(list).height(if loading { 150.0 } else { 420.0 }).width(600.0).into_view()
    });
    let w = TestWindow::new(&host, SIZE);
    record_render_stats(true);
    for seed in 0..3 {
        let n = renders(|| {
            results.set(rows(seed, 20));
            loading.set(false);
        });
        assert_eq!(n, 1, "results landing (seed {seed}) rendered {n} times");
        assert!(host.frame_of_text(&format!("Result {seed}-9")).is_some(), "rows inside the grown viewport are built");
        let n = renders(|| loading.set(true));
        assert_eq!(n, 1, "back to the skeleton rendered {n} times");
    }
    assert_eq!(renders(|| {}), 0, "an idle window renders nothing");

    // Rows mounted below the draw band are rasterized once scrolling brings them near: after a
    // wheel scroll every row in view has ink (none left blank by the deferred display).
    assert_eq!(renders(|| {
        results.set(rows(9, 20));
        loading.set(false);
    }), 1);
    assert!(ink(&host, "Result 9-2") > 30, "visible row drawn");
    let list = host.frame_of_text("Result 9-0").expect("first row");
    assert!(w.driver().scroll(Point::new(list.mid_x(), list.max_y() + 100.0), 0.0, 520.0), "scroll view under the pointer");
    settle();
    for i in [11, 12, 13] {
        let t = format!("Result 9-{i}");
        assert!(ink(&host, &t) > 30, "{t} drawn after scrolling into view");
    }
    record_render_stats(false);
    drop(w);
    host.close();
}

/// Text pixels inside the frame of the `Text` showing `text` in a live capture of `host`.
fn ink(host: &Host, text: &str) -> usize {
    let img = kit_ui::testing::capture_presentation(host, 1.0).expect("live capture");
    let r = host.frame_of_text(text).unwrap_or_else(|| panic!("{text} is built"));
    let (w, h) = (img.width as usize, img.height as usize);
    (r.min_y().max(0.0) as usize..(r.max_y() as usize).min(h))
        .flat_map(|y| (r.min_x().max(0.0) as usize..(r.max_x() as usize).min(w)).map(move |x| (x, y)))
        .filter(|&(x, y)| img.data[(y * w + x) * 4 + 3] > 40)
        .count()
}

fn toggle() {
    let on = State::new(true);
    let o = on.clone();
    let host = Host::new(move || {
        let on = o.get();
        VStack::new(views![
            Text::new(if on { "On" } else { "Off" }),
            Rectangle::new().fill(if on { Color::WHITE } else { Color::BLACK }).frame(FrameSpec::fixed(40.0, 20.0)),
            on.then(|| VStack::new(views![Text::new("Details"), spinner()])),
        ])
        .into_view()
    });
    let w = TestWindow::new(&host, SIZE);
    record_render_stats(true);
    for _ in 0..3 {
        assert_eq!(renders(|| on.set(!on.get())), 1, "toggle off");
        assert!(host.frame_of_text("Details").is_none());
        assert_eq!(renders(|| on.set(!on.get())), 1, "toggle on");
        assert!(host.frame_of_text("Details").is_some());
    }
    record_render_stats(false);
    drop(w);
    host.close();
}

fn text_change() {
    let query = State::new(String::new());
    let q = query.clone();
    let host = Host::new(move || {
        VStack::new(views![
            TextField::new("Search", q.binding()).font(Font::system(16.0, FontWeight::Regular)).width(300.0),
            Text::new(format!("echo: {}", q.get())),
        ])
        .into_view()
    });
    let w = TestWindow::new(&host, SIZE);
    w.set_key_for_test(true);
    // The field sits right above the echo line, centred on the same axis.
    let field = host.frame_of_text("echo: ").map(|r| Point::new(r.mid_x(), r.min_y() - 10.0)).expect("echo text");
    assert!(w.driver().focus_text_field_at(field), "field focused");
    record_render_stats(true);
    for ch in ["a", "b", "c"] {
        assert_eq!(renders(|| assert!(w.type_text(ch))), 1, "typing {ch:?}");
    }
    assert_eq!(query.get(), "abc");
    assert!(host.frame_of_text("echo: abc").is_some());
    record_render_stats(false);
    drop(w);
    host.close();
}

fn main() {
    let cases: [(&str, fn()); 3] = [
        ("list_results_replace_renders_once", list_results_replace),
        ("toggle_renders_once", toggle),
        ("text_change_renders_once", text_change),
    ];
    let filter: Option<String> = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let panics = contained_panics();
    let mut ran = 0;
    for (name, case) in cases {
        if filter.as_deref().is_some_and(|f| !name.contains(f)) {
            continue;
        }
        print!("test {name} ... ");
        case();
        println!("ok");
        ran += 1;
    }
    assert_eq!(contained_panics(), panics, "no entry point panicked");
    println!("\ntest result: ok. {ran} passed");
}
