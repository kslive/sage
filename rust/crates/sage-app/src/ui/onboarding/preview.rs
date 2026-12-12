//! Persistent native-size preview. The form controls and the conversation
//! take their state from the same immutable snapshot in each render.

use kit_ui::prelude::*;
use sage_ai::engine::AiEngine;
use sage_core::localization::{AppLanguage, Key, fill};
use sage_design::prelude::*;

use super::Cx;
use super::art::{Icon, icon};
use super::flow::{Step, Voice};
use super::folder::FolderInfo;

/// Only newly inserted decorations enter. Their outgoing layer is detached
/// immediately so it cannot cover a newer selection.
fn appear(motion: bool, delay: f64, v: View) -> View {
    if !motion {
        return v;
    }
    v.transition(Transition::opacity_from(0.52).combined(Transition::offset(0.0, 4.0))
        .insertion_only().animation(Animation::ease_out(0.19).delay(delay)))
}

/// Median decode throughput rounded to two significant digits for the M5 Pro
/// reference workload (docs/rust-port/PERFORMANCE.md). Other models get no estimate.
fn reference_rate(id: &str) -> Option<u32> {
    Some(match id {
        "qwen3.5-2b" => 170,
        "qwen3.5-4b" => 90,
        "qwen3.5-9b" => 52,
        "gigachat3.1-10b-a1.8b" => 130,
        _ => return None,
    })
}

pub(super) fn model_details(cx: &Cx, width: f64) -> Option<View> {
    let f = cx.ctl.flow();
    if f.step != Step::Ai || f.engine != AiEngine::Local {
        return None;
    }
    let deps = cx.ctl.deps();
    let model = deps.engines.models().spec(f.llm)?;
    let rate = reference_rate(model.id);
    let gb = (deps.physical_memory as f64 / (1u64 << 30) as f64).round() as u64;
    let fits = model.fits_memory(deps.physical_memory);
    let p = cx.p;
    let metric = |icon_id, title, value: String, warn| {
        let color = if warn { p.error } else { p.ac };
        let label = HStack::new(views![
            icon(icon_id, 12.0, color),
            Text::new(cx.t(title)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2),
        ])
        .spacing(5.0);
        VStack::new(views![
            label,
            Text::new(&value).font(sage_font(13.5, FontWeight::Semibold).monospaced_digit())
                .foreground(if warn { p.error } else { p.tx }).id(("metric", title, value)),
        ])
        .spacing(3.0)
        .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY))
    };
    let divider = || Rectangle::new().fill(p.bd2).frame(FrameSpec::fixed(1.0, 27.0));
    let tokens = model.context_tokens;
    let group = if cx.lang == AppLanguage::Ru { " " } else { "," };
    let n = if tokens < 1000 { tokens.to_string() } else { format!("{}{group}{:03}", tokens / 1000, tokens % 1000) };
    let context = fill(cx.t(Key::ObContextValue), &[("n", &n)]);
    let memory = format!("{gb} {}", cx.t(Key::ObUnitGb));
    let hint = fill(cx.t(Key::ObMemoryOk), &[("n", &gb.to_string()), ("min", &model.ram_gb.to_string())]);
    let cells = HStack::new(views![
        rate.map(|n| metric(Icon::Bolt, Key::ObRate, fill(cx.t(Key::ObRateValue), &[("n", &n.to_string())]), false)
            .help(cx.t(Key::ObRateHelp))),
        rate.map(|_| divider()),
        metric(Icon::Doc, Key::ObContext, context, false),
        divider(),
        metric(Icon::Mac, Key::ObMacMemory, memory, !fits).help(&hint),
    ])
    .spacing(0.0)
    .frame(FrameSpec::new().width(width))
    .id("model-details");
    Some(appear(cx.ctl.motion(), 0.04, cells))
}

/// Use native font sizes and fixed header and composer frames throughout.
pub fn preview(cx: &Cx, size: Size, handoff: bool) -> View {
    let p = cx.p;
    let narrow = size.width < 540.0;
    let side_width = (size.width * 0.33).round().clamp(128.0, 224.0);
    let inset = if narrow { 10.0 } else { 18.0 };
    let motion = cx.ctl.motion();
    let f = cx.ctl.flow();
    let step = f.step;
    let ready = step == Step::Setup && f.is_ready();
    let folder = if step >= Step::Folder { f.folder.clone() } else { None };
    let example = step >= Step::Ai && folder.is_some();
    let voice_live = step == Step::Voice && f.voice != Voice::Off;
    let summary = (step == Step::Setup && !ready).then(|| f.summary());
    let engine_label = match f.engine.cloud() {
        None => format!("{} · {}", AiEngine::Local.display_name(), cx.ctl.deps().engines.models().spec(f.llm).map_or("", |m| m.name)),
        Some(pr) => match f.cloud(pr).effective_model() {
            Some(m) => format!("{} · {m}", pr.display_name()),
            None => pr.display_name().to_owned(),
        },
    };
    let footer_model = match f.engine.cloud() {
        None => cx.ctl.deps().engines.models().spec(f.llm).map_or(String::new(), |m| m.name.to_owned()),
        Some(pr) => f.cloud(pr).effective_model().unwrap_or_else(|| pr.display_name().to_owned()),
    };
    let local = f.engine == AiEngine::Local;
    let model_name = footer_model.clone();
    let show_mic = f.voice != Voice::Off || step < Step::Voice;
    drop(f);

    // ── sidebar ─────────────────────────────────────────────────────────────────────────────────
    let traffic = HStack::new((0..3).map(|_| Circle::new().fill(p.bd2).frame(FrameSpec::fixed(12.0, 12.0)).into_view()).collect::<Vec<_>>())
        .spacing(8.0)
        .padding_edges(Edges::TOP, 2.0)
        .padding_edges(Edges::HORIZONTAL, 6.0)
        .padding_edges(Edges::BOTTOM, 14.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .into_view();
    let ws: View = match &folder {
        Some(info) => HStack::new(views![
            icon(Icon::Folder, 15.0, p.ac),
            Text::new(&info.name).font(sage_font(13.5, FontWeight::Semibold)).foreground(p.tx).line_limit(Some(1)),
            icon(Icon::ChevDown, 12.0, p.tx3),
        ])
        .spacing(8.0)
        .into_view(),
        None => Text::new(cx.t(Key::ObPvNoVault)).font(sage_font(if narrow { 11.5 } else { 13.5 }, FontWeight::Medium)).foreground(p.tx3).into_view(),
    };
    let ws = ws.padding_edges(Edges::VERTICAL, 6.0).padding_edges(Edges::HORIZONTAL, 8.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING));
    let search = HStack::new(views![
        icon(Icon::Search, 13.0, p.tx3),
        Text::new(cx.t(Key::NavSearch)).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx3),
        Spacer::new(),
        (!narrow).then(|| Text::new("⌘K")
            .font(Font::system_mono(10.0, FontWeight::Regular))
            .foreground(p.tx3)
            .padding_edges(Edges::HORIZONTAL, 4.0)
            .overlay(RoundedRectangle::new(4.0).stroke_border(p.bd, 1.0))),
    ])
    .spacing(8.0)
    .padding_edges(Edges::VERTICAL, 7.0)
    .padding_edges(Edges::HORIZONTAL, 9.0)
    .background(RoundedRectangle::new(Radius::SM).fill(p.inp))
    .padding_edges(Edges::TOP, 6.0)
    .padding_edges(Edges::BOTTOM, 12.0);
    let files = Text::new(cx.t(Key::AppFiles).to_uppercase())
        .font(sage_font(11.0, FontWeight::Semibold))
        .tracking(0.44)
        .foreground(p.tx3)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .padding_edges(Edges::BOTTOM, 6.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING));
    let tree = match &folder {
        Some(info) => tree_rows(cx, info, example, motion, narrow),
        None => VStack::new(
            [0.70, 0.55, 0.62, 0.48]
                .iter()
                .map(|w| {
                    GeometryReader::new(move |g: &GeometryProxy| {
                        RoundedRectangle::new(5.0).fill(p.bg3).frame(FrameSpec::fixed(g.size().width * w, 9.0)).into_view()
                    })
                    .frame(FrameSpec::new().height(9.0))
                    .padding(8.0)
                    .into_view()
                })
                .collect::<Vec<_>>(),
        )
        .spacing(0.0)
        .into_view(),
    };
    let footer = HStack::new(views![
        if example { status_dot(7.0, None) } else { EmptyView::new().into_view() },
        Text::new(if !example { "—".to_owned() } else if narrow && !local { engine_label.clone() } else { footer_model.clone() })
            .font(sage_font(if narrow { 11.0 } else { 12.0 }, FontWeight::Regular))
            .foreground(if example { p.tx2 } else { p.tx3 })
            .line_limit(Some(2))
            .fixed_size_axes(false, true),
        (!narrow).then(|| Spacer::min_length(0.0)),
        (size.width >= 630.0).then(|| icon(Icon::Gear, 13.0, p.tx3)),
    ])
    .spacing(8.0)
    .padding_edges(Edges::TOP, 9.0)
    .padding_edges(Edges::HORIZONTAL, if narrow { 4.0 } else { 8.0 })
    .padding_edges(Edges::BOTTOM, 2.0)
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::TOP);
    let sidebar = VStack::new(views![traffic, ws, search, files, tree.frame(FrameSpec::new().max_height(f64::INFINITY).alignment(Alignment::TOP)).clipped(), footer])
        .alignment(HAlign::Leading)
        .spacing(0.0)
        .padding_edges(Edges::TOP, 14.0)
        .padding_edges(Edges::HORIZONTAL, if narrow { 5.0 } else { 10.0 })
        .padding_edges(Edges::BOTTOM, 10.0)
        .width(side_width)
        .max_height_infinity()
        .background(p.bg1)
        .overlay_aligned(Rectangle::new().fill(p.bd).width(1.0), Alignment::TRAILING);

    // ── chat ────────────────────────────────────────────────────────────────────────────────────
    // The title and the example badge are anchored. On compact windows
    // the model already has its own persistent place in the sidebar.
    let tag = Text::new(cx.t(Key::ObExample))
        .font(sage_font(10.5, FontWeight::Medium))
        .foreground(p.ac)
        .padding_edges(Edges::VERTICAL, 3.0)
        .padding_edges(Edges::HORIZONTAL, 7.0)
        .background(Capsule::new().fill(p.acs))
        .fixed_size();
    let chip = if let Some(s) = &summary {
        Some(HStack::new(views![
            ZStack::new(views![
                Circle::new().stroke(p.bd2, StrokeStyle::width(2.0)),
                Circle::new().trim(0.0, s.fraction.max(0.001)).stroke(p.ac, StrokeStyle::round(2.0)).rotation_effect(Angle::degrees(-90.0)),
            ])
            .frame(FrameSpec::fixed(13.0, 13.0)),
            Text::new(format!("{} %", (s.fraction * 100.0).round() as i64))
                .font(sage_font(12.0, FontWeight::Medium).monospaced_digit()).foreground(p.tx),
        ]).spacing(7.0).into_view())
    } else if example && !narrow {
        let v = HStack::new(views![
            icon(if local { Icon::Mac } else { Icon::Cloud }, 13.0, p.tx3),
            Text::new(&engine_label).foreground(p.tx).line_limit(Some(1)),
        ])
        .spacing(6.0)
        .font(sage_font(11.5, FontWeight::Medium))
        .padding_edges(Edges::VERTICAL, 5.0)
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .background(RoundedRectangle::new(Radius::SM).fill(p.bg2))
        .overlay(RoundedRectangle::new(Radius::SM).stroke_border(p.bd, 1.0))
        .id(("ob.engine", engine_label));
        Some(appear(motion, 0.0, v))
    } else {
        None
    };
    let head = HStack::new(views![
        Text::new(cx.t(Key::ChatTitle)).font(sage_font(14.0, FontWeight::Semibold)).foreground(p.tx).fixed_size(),
        tag,
        Spacer::min_length(0.0),
        chip,
    ])
    .spacing(7.0)
    .padding_edges(Edges::HORIZONTAL, inset)
    .height(50.0)
    .max_width_infinity()
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::BOTTOM)
    .id("ob.head");

    let exchange = super::story::Exchange::for_selection(cx, &model_name);
    let body = exchange.thread(cx, narrow, inset);

    let scope_chip = HStack::new(views![
        icon(Icon::Folder, 12.0, p.ac),
        Text::new(folder.as_ref().map_or_else(|| cx.t(Key::ObRailFolder).to_owned(), |i| i.name.clone()))
            .font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2).line_limit(Some(1)),
    ])
    .spacing(6.0)
    .padding_edges(Edges::VERTICAL, 4.0)
    .padding_edges(Edges::HORIZONTAL, 9.0)
    .background(RoundedRectangle::new(7.0).fill(p.bg3))
    .fixed_size_axes(false, true);
    let round_btn = |i: Icon, fill: Color, fg: Color| icon(i, 15.0, fg).frame(FrameSpec::fixed(30.0, 30.0)).background(Circle::new().fill(fill));
    let voice = voice_live.then(|| {
        let bars: Vec<View> = [5.0, 11.0, 7.0, 14.0, 9.0, 16.0, 6.0, 12.0, 8.0, 13.0, 5.0, 10.0]
            .iter()
            .map(|h| Capsule::new().fill(p.ac).frame(FrameSpec::fixed(2.0, *h)).into_view())
            .collect();
        HStack::new(views![
            Text::new(cx.t(Key::ObPvListening)).font(sage_font(11.5, FontWeight::Medium)).foreground(p.ac).line_limit(Some(1)),
            (!narrow).then(|| HStack::new(bars).spacing(2.0).frame(FrameSpec::new().height(16.0))),
        ])
        .spacing(7.0)
        .into_view()
    });
    let draft = (Text::verbatim(&exchange.draft).foreground(p.tx) + Text::verbatim("\u{2060}▏").foreground(p.ac))
        .font(sage_font(if narrow { 13.0 } else { 13.5 }, FontWeight::Regular))
        .line_spacing(2.0)
        .line_limit(Some(2))
        .reveal_words(if motion && !handoff { 0.48 } else { 0.0 }, 0.12)
        .frame(FrameSpec::new().max_width(f64::INFINITY).height(38.0).alignment(Alignment::TOP_LEADING))
        .padding_edges(Edges::HORIZONTAL, 2.0)
        .id("ob.draft");
    let controls = HStack::new(views![
        voice.unwrap_or(scope_chip),
        Spacer::min_length(0.0),
        show_mic.then(|| round_btn(Icon::Mic, if voice_live { p.acs } else { Color::CLEAR }, if voice_live { p.ac } else { p.tx2 })),
        icon(Icon::Arrow, 14.0, p.on_accent)
            .rotation_effect(Angle::degrees(-90.0))
            .frame(FrameSpec::fixed(30.0, 30.0))
            .background(Circle::new().fill(p.ac)),
    ])
    .spacing(6.0)
    .height(30.0);
    let composer = VStack::new(views![draft, controls])
        .alignment(HAlign::Leading)
        .spacing(6.0)
        .padding_edges(Edges::TOP, 12.0)
        .padding_edges(Edges::TRAILING, 10.0)
        .padding_edges(Edges::BOTTOM, 10.0)
        .padding_edges(Edges::LEADING, 12.0)
        .background(RoundedRectangle::new(Radius::XL).fill(p.bg2))
        .overlay(RoundedRectangle::new(Radius::XL).stroke_border(p.ac.opacity(0.33), 1.0))
        .background(RoundedRectangle::new(Radius::XL + 3.0).fill(p.ac.opacity(0.065)).padding(-3.0))
        .padding_edges(Edges::TOP, 6.0)
        .padding_edges(Edges::HORIZONTAL, inset)
        .padding_edges(Edges::BOTTOM, 14.0)
        .id("ob.composer");
    // Both widths are already known here. Avoid laying out the whole chat
    // preview at zero and infinite width to determine its share of the HStack.
    let main = VStack::new(views![head, body, composer]).spacing(0.0)
        .frame(FrameSpec::new().width((size.width - side_width).max(0.0)).max_height(f64::INFINITY));

    HStack::new(views![sidebar, main]).spacing(0.0).frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY)).background(p.bg)
}

/// Top-level rows of the picked folder; with the example running, its folder is highlighted, opened
/// and its subfolders listed.
fn tree_rows(cx: &Cx, info: &FolderInfo, example: bool, motion: bool, narrow: bool) -> View {
    let ex_name = info.example.folder.clone();
    let mut rows: Vec<View> = Vec::new();
    for (i, r) in info.rows.iter().enumerate() {
        let hl = example && r.is_folder && ex_name.as_deref() == Some(r.name.as_str());
        let row = tree_row(cx, &r.name, r.is_folder, r.notes, hl, false, narrow);
        rows.push(appear(motion, 0.018 * i.min(7) as f64, row).id(("row", r.name.clone())));
        if hl {
            for (j, k) in info.example.children.iter().take(3).enumerate() {
                let kid = tree_row(cx, &k.name, true, k.notes, false, true, narrow);
                rows.push(appear(motion, 0.05 + 0.025 * j as f64, kid).id(("kid", k.name.clone())));
            }
        }
    }
    VStack::new(rows).alignment(HAlign::Leading).spacing(1.0).into_view()
}

fn tree_row(cx: &Cx, name: &str, folder: bool, notes: u32, hl: bool, child: bool, narrow: bool) -> View {
    let p = cx.p;
    let ic = if !folder {
        Icon::Doc
    } else if hl {
        Icon::FolderOpen
    } else {
        Icon::Folder
    };
    HStack::new(views![
        icon(ic, if child { 14.0 } else { 15.0 }, if hl { p.ac } else { p.tx3 }),
        Text::new(name).font(sage_font(if narrow { 11.5 } else { 13.0 }, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1)),
        Spacer::min_length(4.0),
        (folder && (!narrow || !child)).then(|| Text::new(notes.to_string()).font(sage_font(11.0, FontWeight::Regular).monospaced_digit()).foreground(p.tx3)),
    ])
    .spacing(if narrow { 5.0 } else { 8.0 })
    .padding_edges(Edges::VERTICAL, if narrow { 4.0 } else { 5.0 })
    .padding_edges(Edges::TRAILING, 8.0)
    .padding_edges(Edges::LEADING, if child && narrow { 16.0 } else if child { 26.0 } else { 8.0 })
    .background(RoundedRectangle::new(7.0).fill(if hl { p.acs } else { Color::CLEAR }))
    .animation(SageMotion::quick(), hl)
}
