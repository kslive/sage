//! Chat transcript vs chat concept B (`docs/rust-port/mockups/chat/png/concept-b-*.png`, W11): the four
//! mockup frames rebuilt as `MessageList` states (running trace + table + code + streaming tail; change
//! card + pending delete + answer actions; folded «N шагов» + heading + table; reasoning expanded +
//! failed step + task list + cloud error card), rendered offscreen by the real `transcript_view` at the
//! mockup's main-column width, dark and light. The transcript region of the mockup (header, composer,
//! dock and popovers excluded) and the render are cropped to their content rows, diffed with
//! `kit-visual-diff`, and written as `ref | ours | diff` side-by-sides plus a scoreboard.
//!
//! `cargo run --release -p sage-app --example chat_visual [-- <out dir>]` (default
//! `$TMPDIR/sage-chat-visual`). Offscreen windows only; nothing is shown, no defaults are written.
//!
//! The mockup is HTML (General Sans in Chromium); the render uses the app's fonts through Core Text, so
//! the score is a regression number, not a pass/fail gate: read the side-by-sides.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_cloud::CloudProvider;
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, capture_presentation};
use kit_visual_diff::{Image, Tolerance, compare, straight};
use sage_ai::{AgentError, ChangeState, ConfirmState, EngineRef, AiEngine, Message, Part, StepDetail, StepStatus, TurnStats};
use sage_app::ui::chat::code;
use sage_app::ui::chat::trace::UiToggle;
use sage_app::ui::chat::transcript::{MessageList, TranscriptConfig, set_clipboard_sink, transcript_view};
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;
use sage_tools::{ChangeId, ChangeOp, ChangeRecord, Chip, ChipKind, ConfirmReason, DiffKind, DiffLine, DiffPreview, PendingOp, TurnId};
use sage_vault::RelPath;
use serde_json::json;

/// Mockup window 1180×760 @2x; sidebar 246, rail 240, header 44.
const SCALE: f64 = 2.0;

struct Frame {
    name: &'static str,
    /// Main column width (pt): rail open 694, rail closed 934.
    main_w: f64,
    /// Left edge of the main column in the mockup PNG (px): 486 pt with the rail, 246 pt without.
    main_x: u32,
    /// Transcript region of the mockup PNG in px (x0, y0, x1, y1): below the header, above the
    /// composer / dock, left of popovers.
    region: (u32, u32, u32, u32),
    /// The region ends at a popover that covers the rest of the mockup's transcript: compare our
    /// render down to the same height only.
    cut_at_region: bool,
    build: fn(&Rc<RefCell<MessageList>>),
}

const FRAMES: [Frame; 4] = [
    Frame { name: "stream", main_w: 694.0, main_x: 972, region: (972, 90, 2360, 1268), cut_at_region: false, build: stream },
    Frame { name: "agent", main_w: 694.0, main_x: 972, region: (972, 90, 2360, 1140), cut_at_region: false, build: agent },
    // The @-popover covers the table from y 800 px on.
    Frame { name: "compose", main_w: 694.0, main_x: 972, region: (972, 90, 2360, 800), cut_at_region: true, build: compose },
    // From the «Сжато 14 сообщений» strip (drawn above the first question) to the error card.
    Frame { name: "engine", main_w: 934.0, main_x: 492, region: (492, 90, 1650, 1268), cut_at_region: false, build: engine },
];

fn chip(kind: ChipKind, text: &str, target: Option<&str>) -> Chip {
    Chip { kind, icon: String::new(), text: text.into(), summary: None, target: target.map(str::to_string), hidden: false }
}

fn step(id: &str, tool: &str, c: Chip, status: StepStatus, summary: Option<&str>, args: serde_json::Value, result: Option<serde_json::Value>, error: Option<&str>) -> Part {
    Part::Step {
        call_id: id.into(),
        tool: tool.into(),
        chip: c,
        status,
        summary: summary.map(str::to_string),
        detail: Some(StepDetail { args, result, error: error.map(str::to_string), cached: false, prerun: false }),
    }
}

fn deepseek(total_ms: Option<u64>) -> (Option<EngineRef>, Option<TurnStats>) {
    (
        Some(EngineRef { engine: AiEngine::DeepSeek, model: "deepseek-v4-flash".into(), display: "DeepSeek · deepseek-v4-flash".into() }),
        total_ms.map(|t| TurnStats { total_ms: t, ..Default::default() }),
    )
}

fn answer(parts: Vec<Part>, total_ms: Option<u64>) -> Message {
    let mut m = Message::assistant();
    m.text = parts.iter().filter_map(|p| if let Part::Text { markdown } = p { Some(markdown.as_str()) } else { None }).collect::<Vec<_>>().join("\n\n");
    m.parts = parts;
    (m.engine, m.stats) = deepseek(total_ms);
    m
}

/// The research steps of the stream / compose frames: list, search, 3 reads, «Думал 8 с» — each
/// with a result, so every row has its chevron like the mockup.
fn research_steps() -> Vec<Part> {
    let meetings = json!({"path": "Work/W/Meetings", "total": 6, "entries": [
        {"path": "Work/W/Meetings/Архив", "kind": "folder", "title": "Архив", "note_count": 12},
        {"path": "Work/W/Meetings/Черновики", "kind": "folder", "title": "Черновики", "note_count": 3},
        {"path": "Work/W/Meetings/2026-11-04 Бюджет Q4.md", "kind": "note", "title": "2026-11-04 Бюджет Q4", "modified": "4 нояб"},
        {"path": "Work/W/Meetings/2026-11-12 Синк с дизайном.md", "kind": "note", "title": "2026-11-12 Синк с дизайном", "modified": "12 нояб"},
        {"path": "Work/W/Meetings/2026-11-19 Ретро.md", "kind": "note", "title": "2026-11-19 Ретро", "modified": "19 нояб"},
        {"path": "Work/W/Meetings/Повестка.md", "kind": "note", "title": "Повестка", "modified": "2 дек"}]});
    let hits = json!({"total": 3, "hits": [
        {"path": "Work/W/Meetings/2026-11-04 Бюджет Q4.md", "title": "2026-11-04 Бюджет Q4", "date": "4 нояб"},
        {"path": "Work/W/Meetings/2026-11-12 Синк с дизайном.md", "title": "2026-11-12 Синк с дизайном", "date": "12 нояб"},
        {"path": "Work/W/Meetings/2026-11-19 Ретро.md", "title": "2026-11-19 Ретро", "date": "19 нояб"}]});
    let mut v = vec![
        step("c1", "list", chip(ChipKind::Folder, "Смотрю Work/W/Meetings…", Some("Work/W/Meetings")), StepStatus::Done, Some("4 заметки, 2 папки"), json!({"path": "Work/W/Meetings"}), Some(meetings), None),
        step("c2", "search", chip(ChipKind::Search, "Ищу «бюджет»…", None), StepStatus::Done, Some("3 результата"), json!({"query": "бюджет"}), Some(hits), None),
    ];
    for (i, t) in ["2026-11-04 Бюджет Q4", "2026-11-12 Синк с дизайном", "2026-11-19 Ретро"].iter().enumerate() {
        let p = format!("Work/W/Meetings/{t}.md");
        v.push(step(&format!("r{i}"), "read", chip(ChipKind::Note, &format!("Читаю «{t}»…"), Some(&p)), StepStatus::Done, Some("40 строк"), json!({"path": p}), Some(json!({"path": p, "title": t, "text": "## Итоги\nСогласовано."})), None));
    }
    v.push(Part::Reasoning { text: "Сравниваю суммы по встречам.".into(), seconds: 8.0, done: true });
    v
}

const TABLE: &str = "| Статья | Встреча | Сумма, ₽ | Статус |\n|---|---|--:|---|\n| Квартал целиком | 4 нояб | 640 000 | Согласовано |\n| Дизайн-ревью | 12 нояб | 420 000 | Согласовано |\n| Подрядчики | 19 нояб | 180 000 | Ждёт подписи |";
const LEAD: &str = "Согласовали 2 статьи из 3 — по заметкам из [Meetings](Work/W/Meetings/), главное в [2026-11-04 Бюджет Q4](<Work/W/Meetings/2026-11-04 Бюджет Q4.md>).";

fn stream(list: &Rc<RefCell<MessageList>>) {
    let mut parts = research_steps();
    parts.push(Part::Text {
        markdown: format!(
            "{LEAD}\n\n{TABLE}\n\nСтатус можно держать в свойствах заметки:\n\n```yaml\nbudget:\n  total: 1240000\n  status: частично  # подрядчики ждут подписи\n```\n\nДобавить таблицу в [План](Work/W/План.md) и отметить открытые"
        ),
    });
    let mut a = answer(parts, None);
    a.engine = None;
    let mut l = list.borrow_mut();
    l.replace_all(vec![Message::user("Что решили по бюджету на встречах за ноябрь? Сведи в таблицу.", vec![]), a.clone()]);
    l.set_running(Some(a.id));
}

fn agent(list: &Rc<RefCell<MessageList>>) {
    let plan = RelPath::new("Work/W/План.md").unwrap();
    let dl = |kind, text: &str| DiffLine { kind, text: text.into() };
    let diff = DiffPreview {
        lines: vec![
            dl(DiffKind::Hunk, "@@ -41,3 +41,5 @@"),
            dl(DiffKind::Context, "## Итоги"),
            dl(DiffKind::Context, "Октябрь: 980 000 ₽, всё согласовано."),
            dl(DiffKind::Removed, "Ноябрь: TBD"),
            dl(DiffKind::Added, "Ноябрь: 1 240 000 ₽, согласовано 2 из 3"),
            dl(DiffKind::Added, "- [ ] Подрядчики: 180 000 ₽ — ждёт подписи"),
            dl(DiffKind::Added, "- [x] Дизайн-ревью: 420 000 ₽"),
        ],
        added: 3,
        removed: 1,
        total_lines: 7,
        truncated: false,
    };
    let drafts: Vec<RelPath> = ["A", "B", "C"].iter().map(|n| RelPath::new(&format!("Work/W/Meetings/Черновики/{n}.md")).unwrap()).collect();
    let call = serde_json::from_value(json!({"id": "c-del", "name": "delete", "args": {"paths": drafts.iter().map(|p| p.as_str()).collect::<Vec<_>>()}})).unwrap();
    let op = PendingOp {
        id: "k1".into(),
        call,
        reason: ConfirmReason::Delete,
        paths: drafts,
        to: None,
        notes_inside: 0,
        etags: vec![],
        summary: String::new(),
        chip: chip(ChipKind::Delete, "Удаляю 3 заметки…", None),
    };
    let parts = vec![
        step("c1", "read", chip(ChipKind::Note, "Читаю «План»…", Some("Work/W/План.md")), StepStatus::Done, Some("120 строк"), json!({"path": "Work/W/План.md"}), Some(json!({"path": "Work/W/План.md", "title": "План"})), None),
        Part::Change {
            change: ChangeRecord { id: ChangeId("t/1".into()), op: ChangeOp::Edit, path: plan, from: None, also: vec![], diff: Some(diff), call_id: "c-edit".into(), turn: Some(TurnId("t".into())), journaled: true },
            state: ChangeState::Applied,
        },
        step("c3", "list", chip(ChipKind::Folder, "Смотрю Meetings/Черновики…", None), StepStatus::Done, Some("3 заметки"), json!({"path": "Meetings/Черновики"}), None, None),
        Part::Confirm { id: "k1".into(), op, state: ConfirmState::Pending },
        Part::Text { markdown: "Добавил итог за ноябрь в [План](Work/W/План.md). Три черновика удалю, когда подтвердите.".into() },
    ];
    let mut a = answer(parts, Some(4200));
    a.turn = Some(TurnId("t".into()));
    list.borrow_mut().replace_all(vec![Message::user("Добавь итог в План и удали черновики из Meetings/Черновики", vec![]), a]);
}

fn compose(list: &Rc<RefCell<MessageList>>) {
    let mut parts = research_steps();
    parts.push(Part::Text { markdown: format!("### Бюджет за ноябрь\n\n{LEAD}\n\n{TABLE}\n| Итого | | 1 240 000 | |\n\nДобавить таблицу в [План](Work/W/План.md) и отметить открытые статьи?") });
    list.borrow_mut().replace_all(vec![answer(parts, Some(6800))]);
}

fn engine(list: &Rc<RefCell<MessageList>>) {
    let meetings = json!({"path": "Work/W/Meetings", "total": 6, "entries": [
        {"path": "Work/W/Meetings/Архив", "kind": "folder", "title": "Архив", "note_count": 12},
        {"path": "Work/W/Meetings/2026-12-11 Синк с дизайном.md", "kind": "note", "title": "2026-12-11 Синк с дизайном", "modified": "11 дек"}]});
    let first = answer(
        vec![
            // Compaction of the earlier conversation: the strip shows above this answer's question.
            Part::Summary { compacted: 14, text: "• Обсуждали бюджет за ноябрь и встречи с дизайном.".into() },
            Part::Reasoning { text: "Вчера — 11 декабря. Область чата — Work/W/Meetings: смотрю список папки и ищу заметки с датой 2026-12-11.".into(), seconds: 6.0, done: true },
            step("c1", "list", chip(ChipKind::Folder, "Смотрю Work/W/Meetings…", None), StepStatus::Done, Some("4 заметки, 2 папки"), json!({"path": "Work/W/Meetings"}), Some(meetings), None),
            step("c2", "frontmatter", chip(ChipKind::Search, "Ищу по свойствам…", None), StepStatus::Failed, None, json!({"query": "date:2026-12-11"}), None, Some("индекс ещё строится, смотрю имена")),
            Part::Text { markdown: "Вчера была одна встреча — [2026-12-11 Синк с дизайном](<Work/W/Meetings/2026-12-11 Синк с дизайном.md>). Задачи из неё:\n\n- [x] Согласовать макеты чата\n- [ ] Собрать отзывы к пятнице".into() },
        ],
        Some(3100),
    );
    let mut second = answer(vec![Part::Error { error: AgentError::CloudTimeout(CloudProvider::DeepSeek), details: Some("timeout after 60 s".into()) }], None);
    second.text.clear();
    let id = first.id;
    let mut l = list.borrow_mut();
    l.replace_all(vec![Message::user("Какие встречи были вчера в Meetings?", vec![]), first, Message::user("А что по ретро?", vec![]), second]);
    // Node keys are part indices: the reasoning is part 1 (after the summary).
    l.toggle(id, UiToggle::Node(1));
}

// ------------------------------------------------------------------------------------------ images

fn crop(img: &Image, x0: u32, y0: u32, x1: u32, y1: u32) -> Image {
    let (x1, y1) = (x1.min(img.width), y1.min(img.height));
    let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in y0..y1 {
        let i = ((y * img.width + x0) * 4) as usize;
        data.extend_from_slice(&img.data[i..i + (w * 4) as usize]);
    }
    Image::new(w, h, data)
}

/// First and last rows holding anything but the background (± 4 channel levels).
fn content_rows(img: &Image, bg: [u8; 3]) -> Option<(u32, u32)> {
    let ink = |y: u32| (0..img.width).filter(|&x| img.px(x, y)[..3].iter().zip(bg).any(|(a, b)| a.abs_diff(b) > 4)).count() > 1;
    let top = (0..img.height).find(|&y| ink(y))?;
    let bottom = (0..img.height).rev().find(|&y| ink(y))?;
    Some((top, bottom + 1))
}

fn hcat(images: &[&Image], bg: [u8; 3]) -> Image {
    let gap = 24;
    let w: u32 = images.iter().map(|i| i.width).sum::<u32>() + gap * (images.len() as u32 - 1);
    let h = images.iter().map(|i| i.height).max().unwrap_or(0);
    let mut out = Image::filled(w, h, [bg[0], bg[1], bg[2], 255]);
    let mut x0 = 0;
    for img in images {
        for y in 0..img.height {
            let src = (y * img.width * 4) as usize;
            let dst = ((y * w + x0) * 4) as usize;
            out.data[dst..dst + (img.width * 4) as usize].copy_from_slice(&img.data[src..src + (img.width * 4) as usize]);
        }
        x0 += img.width + gap;
    }
    out
}

fn mockups() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/rust-port/mockups/chat/png")
}

fn render(frame: &Frame, dark: bool) -> Image {
    set_palette(if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) });
    let list = Rc::new(RefCell::new(MessageList::default()));
    let cfg = TranscriptConfig { engine_label: "DeepSeek".into(), local_ready: true, ..TranscriptConfig::default() };
    let l2 = list.clone();
    let host = Host::new(move || transcript_view(l2.clone(), cfg.clone()).background(palette().bg));
    let w = TestWindow::new(&host, Size::new(frame.main_w, 1400.0));
    w.pump(0.1);
    (frame.build)(&list);
    host.render_now();
    let t0 = Instant::now();
    while code::cache_len() == 0 && t0.elapsed() < Duration::from_secs(5) {
        w.pump(0.02);
    }
    w.pump(0.6);
    host.render_now();
    w.pump(0.4);
    straight(&capture_presentation(&host, SCALE).expect("capture"))
}

fn main() {
    sage_core::test_support::install_identity();
    SageFonts::register().expect("fonts");
    set_language(AppLanguage::Ru);
    set_clipboard_sink(Some(Rc::new(|_| {})));
    let out = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sage-chat-visual"));
    std::fs::create_dir_all(&out).unwrap();
    let mut board = String::from("| frame | scheme | ref rows (pt) | ours rows (pt) | diff % | mean Δ | side-by-side |\n|---|---|--:|--:|--:|--:|---|\n");
    for frame in &FRAMES {
        for dark in [true, false] {
            let scheme = if dark { "dark" } else { "light" };
            let bg = if dark { [0x08, 0x09, 0x0A] } else { [0xFF, 0xFF, 0xFF] };
            let mock = Image::read_png(&mockups().join(format!("concept-b-{}-{scheme}.png", frame.name))).expect("mockup png");
            let (x0, y0, x1, y1) = frame.region;
            let region = crop(&mock, x0, y0, x1, y1);
            let (rt, rb) = content_rows(&region, bg).expect("mockup content");
            let reference = crop(&region, 0, rt, region.width, rb);
            let ours_full = render(frame, dark);
            // Same columns as the mockup region (relative to the main column), content from its top row.
            let ours_cols = crop(&ours_full, x0 - frame.main_x, 0, x1 - frame.main_x, ours_full.height);
            let (ot, ob) = content_rows(&ours_cols, bg).expect("render content");
            let ob = if frame.cut_at_region { ob.min(ot + reference.height) } else { ob };
            let ours = crop(&ours_cols, 0, ot, ours_cols.width, ob);
            let (m, d) = compare(&reference, &ours, &Tolerance { threshold: 0.1, max_diff_percent: 100.0, include_aa: false });
            let side = hcat(&[&reference, &ours, &d.diff], bg);
            let path = out.join(format!("{}-{scheme}.png", frame.name));
            side.write_png(&path).unwrap();
            board.push_str(&format!(
                "| {} | {scheme} | {:.0} | {:.0} | {:.1} | {:.1} | {} |\n",
                frame.name,
                reference.height as f64 / SCALE,
                ours.height as f64 / SCALE,
                m.diff_percent,
                m.mean_channel_delta,
                path.display()
            ));
        }
    }
    set_clipboard_sink(None);
    std::fs::write(out.join("scoreboard.md"), &board).unwrap();
    print!("{board}");
}
