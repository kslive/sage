//! Results-landing bench: a search-palette-shaped overlay (field, a lazy result list in a scroll
//! view whose height follows its measured content, 20 rows with an SF Symbol icon, two text lines,
//! a folder chip button and hover tracking) in an offscreen, never-shown `TestWindow`. One state
//! change (rows replaced, loading → false) per sample; reports the renders it caused and their
//! main-thread time.
//!
//! `cargo run --release -p kit-ui --example list-bench` (`KIT_UI_TRACE_RENDER=1`: one line per
//! render).

use std::rc::Rc;
use std::time::Duration;

use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, pump};

const SIZE: Size = Size { width: 1180.0, height: 760.0 };
const ROWS: usize = 20;
const SAMPLES: usize = 120;
const MAX_LIST_HEIGHT: f64 = 420.0;

#[derive(Clone)]
struct Row {
    path: String,
    title: String,
    snippet: String,
    folder: String,
    folder_kind: bool,
}

#[derive(Clone)]
struct Model {
    query: State<String>,
    loading: State<bool>,
    rows: State<Rc<[Row]>>,
    selected: State<usize>,
    hovered: State<Option<String>>,
    list_height: State<f64>,
}

fn rows(seed: usize) -> Rc<[Row]> {
    (0..ROWS)
        .map(|i| Row {
            path: format!("notes/{seed}/{i}.md"),
            title: format!("Заметка {seed}-{i} о планировании недели"),
            snippet: format!("…фрагмент текста {i}, где встречается запрос {seed} и ещё немного слов…"),
            folder: format!("Папка {}", i % 5),
            folder_kind: i % 7 == 0,
        })
        .collect()
}

fn row_view(r: &Row, selected: bool, hovered: bool, m: &Model) -> View {
    let chip = Text::new(&r.folder)
        .font(Font::system(11.5, FontWeight::Regular))
        .foreground(Color::hex("#8A8F98"))
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .background(RoundedRectangle::new(4.0).fill(Color::hex("#1E2024")));
    let chip = Button::new(|| {}, chip).button_style(ButtonStyle::Plain).cursor(Cursor::PointingHand);
    let label = HStack::new(views![
        Image::system(if r.folder_kind { "folder" } else { "doc.text" }).font(Font::system(15.0, FontWeight::Regular)).foreground(Color::hex("#B4B8BF")).width(22.0),
        VStack::new(views![
            Text::new(&r.title).font(Font::system(13.5, FontWeight::Medium)).foreground(Color::WHITE).line_limit(Some(1)),
            Text::new(&r.snippet).font(Font::system(12.0, FontWeight::Regular)).foreground(Color::hex("#8A8F98")).line_limit(Some(1)),
        ])
        .alignment(HAlign::Leading)
        .spacing(2.0),
        Spacer::new(),
        chip,
    ])
    .spacing(13.0)
    .padding_edges(Edges::HORIZONTAL, 11.0)
    .padding_edges(Edges::VERTICAL, 11.0)
    .content_shape(Rectangle::new())
    .background(selected.then(|| RoundedRectangle::new(8.0).fill(Color::hex("#24272C"))));
    let (hv, key) = (m.hovered.clone(), r.path.clone());
    Button::new(|| {}, label)
        .button_style(ButtonStyle::Plain)
        .into_view()
        .background(hovered.then(|| RoundedRectangle::new(8.0).fill(Color::hex("#24272C"))))
        .on_hover(move |inside| {
            if inside {
                hv.set(Some(key.clone()));
            } else if hv.with(|h| h.as_deref() == Some(key.as_str())) {
                hv.set(None);
            }
        })
}

fn list(m: &Model) -> View {
    let loading = m.loading.get();
    let rows = m.rows.get();
    let mut children: Vec<View> = vec![
        Text::new(if loading { "ПОИСК…" } else { "РЕЗУЛЬТАТЫ" }).font(Font::system(11.0, FontWeight::Semibold)).foreground(Color::hex("#6B7079")).padding(6.0),
    ];
    if loading {
        children.extend((0..4).map(|i| {
            HStack::new(views![
                RoundedRectangle::new(4.0).fill(Color::hex("#1E2024")).frame(FrameSpec::fixed(18.0, 18.0)),
                RoundedRectangle::new(4.0).fill(Color::hex("#1E2024")).frame(FrameSpec::fixed(200.0, 9.0)),
                Spacer::new(),
            ])
            .padding(11.0)
            .id(("skeleton", i))
        }));
    } else {
        let selected = rows.get(m.selected.get()).map(|r| r.path.clone());
        let hovered = m.hovered.get();
        let m2 = m.clone();
        children.push(ForEach::lazy(
            rows,
            |r: &Row| r.path.clone(),
            move |r: &Row| row_view(r, selected.as_deref() == Some(r.path.as_str()), hovered.as_deref() == Some(r.path.as_str()), &m2).id(r.path.clone()),
        ));
    }
    children.push(Rectangle::new().fill(Color::hex("#2A2D33")).height(1.0).padding_edges(Edges::VERTICAL, 6.0));
    children.push(Text::new(format!("Спросить ИИ: «{}»", m.query.get())).font(Font::system(13.5, FontWeight::Medium)).padding(11.0).id("ask"));
    LazyVStack::new(children).alignment(HAlign::Leading).spacing(2.0).padding(7.0).into_view()
}

fn palette(m: &Model) -> View {
    let field = TextField::new("Поиск", m.query.binding()).font(Font::system(16.0, FontWeight::Regular));
    let header = HStack::new(views![
        Image::system("magnifyingglass").font(Font::system(16.0, FontWeight::Regular)).foreground(Color::hex("#6B7079")),
        field,
        Text::new("ESC").font(Font::system(11.0, FontWeight::Regular)).padding(4.0),
    ])
    .spacing(11.0)
    .padding(15.0);
    let content = list(m);
    let h = m.list_height.clone();
    let scroll = ScrollView::vertical(content.on_geometry_change(move |s| h.set_if_changed(s.height.min(MAX_LIST_HEIGHT)))).height(m.list_height.get());
    let panel = VStack::new(views![header, scroll]).spacing(0.0).background(RoundedRectangle::new(12.0).fill(Color::hex("#16171A"))).width(600.0);
    ZStack::new(views![Color::BLACK.opacity(0.45), panel.padding_edges(Edges::TOP, 90.0)]).alignment(Alignment::TOP).into_view()
}

fn percentile(v: &[f64], p: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((s.len() - 1) as f64 * p / 100.0).round() as usize]
}

fn main() {
    let m = Model {
        query: State::new("план".into()),
        loading: State::new(true),
        rows: State::new(Rc::from(Vec::new())),
        selected: State::new(0),
        hovered: State::new(None),
        list_height: State::new(0.0),
    };
    let m2 = m.clone();
    let host = Host::new(move || palette(&m2));
    let w = TestWindow::new(&host, SIZE);
    w.set_key_for_test(true);
    pump(0.1);
    record_render_stats(true);
    let (mut totals, mut counts, mut firsts) = (vec![], vec![], vec![]);
    for i in 0..SAMPLES {
        // Back to the skeleton (not measured).
        m.loading.set(true);
        m.query.set(format!("план {i}"));
        pump(0.02);
        let _ = take_render_stats();
        // Results land: one state change. A full list starts at the height cap (as the palette
        // does); its measured height would otherwise re-render once (app-level geometry feedback).
        m.list_height.set_if_changed(MAX_LIST_HEIGHT);
        m.rows.set(rows(i));
        m.loading.set(false);
        let deadline = std::time::Instant::now() + Duration::from_millis(60);
        while std::time::Instant::now() < deadline {
            pump(0.005);
        }
        let stats = take_render_stats();
        let ms: Vec<f64> = stats.iter().map(|s| s.total.as_secs_f64() * 1000.0).collect();
        totals.push(ms.iter().sum::<f64>());
        firsts.push(ms.first().copied().unwrap_or(0.0));
        counts.push(stats.len() as f64);
    }
    println!(
        "list_bench rows={ROWS} samples={SAMPLES}: results_main_ms p50 {:.2} p95 {:.2} | first render p50 {:.2} p95 {:.2} | renders per change max {} p50 {}",
        percentile(&totals, 50.0),
        percentile(&totals, 95.0),
        percentile(&firsts, 50.0),
        percentile(&firsts, 95.0),
        percentile(&counts, 100.0),
        percentile(&counts, 50.0),
    );
    drop(w);
    host.close();
}
