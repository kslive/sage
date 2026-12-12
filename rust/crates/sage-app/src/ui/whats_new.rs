//! «Что нового» for users updating from 1.x.
//!
//! * [`whats_new_showcase`] — Sage 2.0, concept B «Чат на сцене» (owner-approved mockup
//!   `docs/rust-port/mockups/first-run/whats-new-b.html`, storyboard `wn-b-entrance`): headline + four
//!   metrics, three feature rows + «Попробовать в чате» on the left; on the right the chat panel plays one scripted
//!   exchange once (question → three tool steps tick → answer word by word → change card with «Отменить»),
//!   ≈ 2.8 s, never repeated. Migration facts under it: what came along, and the real space freed by the
//!   Whisper cleanup (M3), hidden when nothing was freed. Designed at 920×620 and scaled ×k (1…1.3) for
//!   larger windows (every metric, so text stays crisp). Reduce Motion: the final state at once.
//!   Shown once (M9 `WhatsNewPlan::Showcase`), reopenable from Settings › Updates.
//! * [`release_notes_card`] — 2.0.x patch releases: the 1.1.0 `WhatsNewOverlay` card 1:1 (release notes
//!   of this version, `ReleaseNotes.announcement` in the UI language, scroll above 380 pt).

use std::cell::Cell;
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key, fill, t};
use sage_core::settings::SettingsOn;
use sage_design::prelude::*;

use super::onboarding::art::{self, BtnSize, Icon, icon};

/// Migration facts and the user's engine for the showcase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhatsNewFacts {
    /// `migrations::Report::whisper_freed_bytes()`: `Some` only on the launch M3 removed Whisper.
    pub whisper_freed_bytes: Option<u64>,
    /// A DeepSeek key came along from 1.x.
    pub had_deepseek_key: bool,
    /// `EngineStore::snapshot().label()` («На Mac · Qwen3.5 4B»).
    pub engine_label: String,
    /// The selected engine runs on this Mac (chip icon).
    pub engine_local: bool,
}

/// Scale of every metric: 1 at 920×620, up to 1.3 on large windows.
#[derive(Clone, Copy)]
struct M {
    k: f64,
}

impl M {
    fn for_size(s: Size) -> M {
        M { k: (s.width / 920.0).min(s.height / 620.0).clamp(1.0, 1.3) }
    }
    fn s(&self, v: f64) -> f64 {
        v * self.k
    }
}

/// Showcase timeline (seconds after appearing), mockup `whats-new-b.html`.
pub mod timeline {
    /// Tool step `i` (0-based) enters at `STEP0 + i × STEP_GAP` and ticks ✓ `TICK` later.
    pub const STEP0: f64 = 0.76;
    pub const STEP_GAP: f64 = 0.40;
    pub const TICK: f64 = 0.33;
    /// The answer streams from here, one word per `WORD`.
    pub const ANSWER: f64 = 2.0;
    pub const WORD: f64 = 0.022;
    pub const CHANGE: f64 = 2.45;
    pub const FOOTER: f64 = 2.65;
    /// Everything has settled.
    pub const END: f64 = 3.2;
}

/// The 2.0 showcase (full window over the app). `on_try_chat` («Попробовать в чате») and `on_close`
/// («Позже», ×, Esc) both record `sage.whatsnew.version` first.
pub fn whats_new_showcase(
    defaults: &'static kit_platform::prefs::Defaults,
    facts: WhatsNewFacts,
    motion: bool,
    on_try_chat: Rc<dyn Fn()>,
    on_close: Rc<dyn Fn()>,
) -> View {
    let mark = Rc::new(move || SettingsOn::new(defaults).set_whats_new_version(Some(sage_core::APP_VERSION)));
    let (m1, m2) = (mark.clone(), mark);
    let try_chat: Rc<dyn Fn()> = Rc::new(move || {
        m1();
        on_try_chat();
    });
    let close: Rc<dyn Fn()> = Rc::new(move || {
        m2();
        on_close();
    });
    showcase(facts, motion, true, try_chat, close)
}

/// Manual replay has no migration claims or writes to the announcement marker.
pub(crate) fn showcase(
    facts: WhatsNewFacts,
    motion: bool,
    from_upgrade: bool,
    try_chat: Rc<dyn Fn()>,
    close: Rc<dyn Fn()>,
) -> View {
    stateful(move |scope| {
        let shown = scope.state(|| !motion);
        // Script progress: tool steps ticked, answer words shown.
        let ticks = scope.state(|| if motion { 0usize } else { 3 });
        let words = scope.state(|| if motion { 0usize } else { usize::MAX });
        let timers = scope.retained(|| Cell::new(None::<Vec<Timer>>));
        let s = shown.clone();
        let (tk, wd) = (ticks.clone(), words.clone());
        let cx = Cx {
            facts: facts.clone(),
            from_upgrade,
            motion,
            shown: shown.get(),
            ticks: ticks.get(),
            words: words.get(),
            try_chat: try_chat.clone(),
            close: close.clone(),
        };
        let timers = timers.clone();
        GeometryReader::new(move |geo: &GeometryProxy| layout(&cx, geo.size()))
            .background(palette().bg)
            .ignores_safe_area()
            .on_appear(move || {
                s.set(true);
                if !motion {
                    return;
                }
                let mut ts = Vec::new();
                for i in 0..3 {
                    let tk = tk.clone();
                    ts.push(Timer::once(timeline::STEP0 + timeline::STEP_GAP * i as f64 + timeline::TICK, move || tk.set(i + 1)));
                }
                let n = words_of(t(Key::WnDemoA)).len();
                // One word per 22 ms (≈ 0.4 s of tiny renders), one-shot timers only.
                for i in 0..n {
                    let wd = wd.clone();
                    ts.push(Timer::once(timeline::ANSWER + timeline::WORD * i as f64, move || wd.set(i + 1)));
                }
                timers.set(Some(ts));
            })
    })
}

#[derive(Clone)]
struct Cx {
    facts: WhatsNewFacts,
    from_upgrade: bool,
    motion: bool,
    shown: bool,
    ticks: usize,
    words: usize,
    try_chat: Rc<dyn Fn()>,
    close: Rc<dyn Fn()>,
}

impl Cx {
    /// Entrance: fade + rise on a spring `delay` after appearing (mockup `enter()`).
    fn enter(&self, v: impl IntoView, delay: f64, rise: f64, scale: f64, anim: Animation) -> View {
        let v = v.into_view();
        if !self.motion {
            return v;
        }
        let s = self.shown;
        v.opacity(if s { 1.0 } else { 0.0 })
            .offset(0.0, if s { 0.0 } else { rise })
            .scale_effect(if s { 1.0 } else { scale })
            .animation(anim.delay(delay), s)
    }
}

fn words_of(s: &str) -> Vec<&str> {
    s.split(' ').collect()
}

fn layout(cx: &Cx, size: Size) -> View {
    let p = palette();
    let m = M::for_size(size);
    let left = left_column(cx, &m);
    let right = right_column(cx, &m);
    let glow = ZStack::new(views![
        Rectangle::new().fill(RadialGradient::new(
            Gradient::stops(vec![(p.ob_top, 0.0), (p.bg, 0.6)]),
            UnitPoint::new(0.5, -0.1),
            0.0,
            size.width.max(size.height) * 0.8,
        )),
        Rectangle::new().fill(RadialGradient::new(
            Gradient::colors(vec![p.ac.opacity(0.13), Color::CLEAR]),
            UnitPoint::new(0.78, 0.46),
            0.0,
            m.s(520.0),
        )),
    ])
    .allows_hit_testing(false);
    let close = {
        let c = cx.close.clone();
        Button::new(
            move || c(),
            icon(Icon::Close, m.s(12.0), p.tx2)
                .frame(FrameSpec::fixed(m.s(30.0), m.s(30.0)))
                .background(Circle::new().fill(p.bg2))
                .overlay(Circle::new().stroke_border(p.bd, 1.0)),
        )
        .button_style(ButtonStyle::Plain)
        .keyboard_shortcut_cancel()
        .help(t(Key::WnClose))
        .accessibility_label(t(Key::WnClose))
        .padding_edges(Edges::TOP, m.s(14.0))
        .padding_edges(Edges::TRAILING, m.s(16.0))
    };
    let content = HStack::new(views![left, right.width(m.s(404.0)).max_height_infinity()])
        .alignment(VAlign::Top)
        .spacing(m.s(40.0))
        .padding_edges(Edges::TOP, m.s(52.0))
        .padding_edges(Edges::TRAILING, m.s(44.0))
        .padding_edges(Edges::BOTTOM, m.s(26.0))
        .padding_edges(Edges::LEADING, m.s(48.0))
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY));
    // Modal: a full-window hit target below the content swallows clicks meant for the app.
    let blocker = Color::CLEAR.into_view().content_shape(Rectangle::new()).on_tap(|| {});
    ZStack::new(views![glow, blocker, content, close])
        .alignment(Alignment::TOP_TRAILING)
        .frame(FrameSpec::fixed(size.width, size.height))
}

/// Sample from the 2.0 release build on an M5 Pro, not telemetry. See
/// docs/rust-port/PERFORMANCE.md for the workload, exclusions and raw values.
fn measurements(cx: &Cx, m: &M) -> View {
    let p = palette();
    let metric = |n: &str, unit: Key, caption: Key, delay: f64| {
        let pair = HStack::new(views![
            Text::new(n).font(sage_font(m.s(21.0), FontWeight::Semibold)).foreground(p.tx).tracking(m.s(-0.45)),
            Text::new(t(unit)).font(sage_font(m.s(12.5), FontWeight::Medium)).foreground(p.ac),
        ])
        .alignment(VAlign::FirstTextBaseline)
        .spacing(m.s(3.0));
        let cell = VStack::new(views![
            pair,
            Text::new(t(caption)).font(sage_font(m.s(11.5), FontWeight::Regular)).foreground(p.tx2),
        ])
        .alignment(HAlign::Leading)
        .spacing(m.s(2.0))
        .fixed_size();
        cx.enter(cell, delay, m.s(6.0), 1.0, Animation::ease_out(0.28))
    };
    let divider = || Rectangle::new().fill(p.bd2).frame(FrameSpec::fixed(1.0, m.s(30.0)));
    let title = HStack::new(views![
        icon(Icon::Bolt, m.s(14.0), p.ac),
        Text::new(t(Key::WnFastTitle)).font(sage_font(m.s(13.0), FontWeight::Semibold)).foreground(p.tx),
    ])
    .spacing(m.s(6.0));
    let values = HStack::new(views![
        metric("≈20", Key::ObUnitMb, Key::WnIdle, 0.29),
        Spacer::min_length(0.0), divider(), Spacer::min_length(0.0),
        metric("≈27", Key::ObUnitMb, Key::WnAfterChat, 0.34),
        Spacer::min_length(0.0), divider(), Spacer::min_length(0.0),
        metric("≈6", Key::WnMs, Key::WnSwitch, 0.39),
    ])
    .spacing(0.0);
    VStack::new(views![
        title,
        values,
        Text::new(t(Key::WnFastSub)).font(sage_font(m.s(11.0), FontWeight::Regular)).foreground(p.tx2),
    ])
    .alignment(HAlign::Leading)
    .spacing(m.s(7.0))
    .padding_edges(Edges::HORIZONTAL, m.s(14.0))
    .padding_edges(Edges::VERTICAL, m.s(11.0))
    .frame(FrameSpec::new().max_width(m.s(420.0)).alignment(Alignment::LEADING))
    .background(RoundedRectangle::new(m.s(12.0)).fill(p.ac.opacity(if p.is_dark { 0.065 } else { 0.045 })))
    .overlay(RoundedRectangle::new(m.s(12.0)).stroke_border(p.ac.opacity(0.18), 1.0))
    .id("showcase-performance")
}

fn left_column(cx: &Cx, m: &M) -> View {
    let p = palette();
    let kick_mark = app_mark(m.s(22.0));
    let kick_mark = if cx.motion {
        kick_mark.scale_effect(if cx.shown { 1.0 } else { 0.4 }).animation(Animation::spring(0.7, 0.58), cx.shown)
    } else {
        kick_mark
    };
    let kick = HStack::new(views![
        kick_mark,
        Text::new("SAGE 2.0").font(sage_font(m.s(12.0), FontWeight::Semibold)).tracking(0.5).foreground(p.ac),
    ])
    .spacing(m.s(9.0));
    // Headline with the accent tail («видит ваши заметки») in a tx → accent gradient.
    let hero = t(Key::WnHero);
    let accent = t(Key::WnHeroAccent);
    let (head, tail) = match hero.strip_suffix(accent) {
        Some(h) => (h, accent),
        None => (hero, ""),
    };
    let display = SageFontFamily::font(SageFontFamily::DISPLAY_HEAVY, m.s(40.0), FontWeight::Heavy);
    // Accent tail: mockup `.hl em { linear-gradient(120deg, --tx 0%, --ac 90%); background-clip: text }`.
    // CSS slices the gradient across the wrapped fragments (kit `foreground_gradient` does the
    // same); on a box this wide 120° is ≈ horizontal from 10.5 % to 89.5 % of the width (the vertical
    // component moves the colour by < 5 % over one line).
    let tail_gradient = LinearGradient::new(Gradient::stops(vec![(p.tx, 0.0), (p.ac, 0.9)]), UnitPoint::new(0.105, 0.5), UnitPoint::new(0.895, 0.5));
    let headline = (Text::new(head).foreground(p.tx) + Text::new(tail).foreground(p.ac).foreground_gradient(tail_gradient))
    .font(display)
    .tracking(-1.2 * m.k)
    .line_spacing(0.0)
    .fixed_size_axes(false, true);
    let lead = Text::new(t(Key::WnHeroSub))
        .font(sage_font(m.s(14.0), FontWeight::Regular))
        .foreground(p.tx2)
        .line_spacing(m.s(4.0))
        .frame(FrameSpec::new().max_width(m.s(420.0)).alignment(Alignment::LEADING))
        .fixed_size_axes(false, true);
    let feats = [
        (Icon::SparkB, Key::WnModelsTitle, Key::WnModelsSub),
        (Icon::Cloud, Key::WnCloudTitle, Key::WnCloudSub),
        (Icon::Wave, Key::WnVoiceTitle, Key::WnVoiceSub),
    ];
    let feat_rows: Vec<View> = feats
        .iter()
        .enumerate()
        .map(|(i, (ic, title, sub))| {
            let row = HStack::new(views![
                icon(*ic, m.s(14.0), p.ac).frame(FrameSpec::fixed(m.s(28.0), m.s(28.0))).background(RoundedRectangle::new(m.s(8.0)).fill(p.acs)),
                VStack::new(views![
                    Text::new(t(*title)).font(sage_font(m.s(13.5), FontWeight::Semibold)).foreground(p.tx),
                    Text::new(t(*sub)).font(sage_font(m.s(12.0), FontWeight::Regular)).foreground(p.tx2).fixed_size_axes(false, true),
                ])
                .alignment(HAlign::Leading)
                .spacing(m.s(1.0)),
                Spacer::min_length(0.0),
            ])
            .alignment(VAlign::Top)
            .spacing(m.s(12.0));
            cx.enter(row, 0.38 + 0.06 * i as f64, m.s(10.0), 1.0, Animation::spring(0.6, 0.8))
        })
        .collect();
    let ctas = HStack::new(views![
        art::button(&p, t(Key::WnTryInChat), true, true, BtnSize::Large, None, true, m.k, cx.try_chat.clone())
            .shadow(p.ac.opacity(0.3), m.s(11.0), 0.0, m.s(8.0))
            .keyboard_shortcut_default(),
        art::button(&p, t(Key::WnLater), false, false, BtnSize::Large, None, true, m.k, cx.close.clone()),
    ])
    .spacing(m.s(10.0));
    let moved = HStack::new(views![
        icon(Icon::Check, m.s(13.0), p.ac),
        Text::new(t(if cx.facts.had_deepseek_key { Key::WnMoved } else { Key::WnMovedNoKey }))
            .font(sage_font(m.s(12.0), FontWeight::Regular))
            .foreground(p.tx2)
            .fixed_size_axes(false, true),
    ])
    .spacing(m.s(7.0));
    let spring = || Animation::spring(0.6, 0.8);
    VStack::new(views![
        cx.enter(kick, 0.0, 0.0, 1.0, spring()),
        cx.enter(headline.padding_edges(Edges::TOP, m.s(12.0)), 0.08, m.s(18.0), 1.0, spring()),
        cx.enter(lead.padding_edges(Edges::TOP, m.s(10.0)), 0.16, m.s(12.0), 1.0, spring()),
        cx.enter(measurements(cx, m).padding_edges(Edges::TOP, m.s(16.0)), 0.23, m.s(8.0), 1.0, spring()),
        VStack::new(feat_rows).alignment(HAlign::Leading).spacing(m.s(10.0)).padding_edges(Edges::TOP, m.s(16.0)),
        Spacer::min_length(m.s(14.0)),
        cx.enter(ctas, 0.56, m.s(10.0), 1.0, spring()),
        cx.from_upgrade.then(|| cx.enter(moved.padding_edges(Edges::TOP, m.s(12.0)), 0.64, m.s(6.0), 1.0, spring())),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    .padding_edges(Edges::TOP, m.s(8.0))
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
}

fn right_column(cx: &Cx, m: &M) -> View {
    let p = palette();
    let card = chat_card(cx, m);
    let card = if cx.motion {
        card.opacity(if cx.shown { 1.0 } else { 0.0 })
            .offset(0.0, if cx.shown { 0.0 } else { m.s(24.0) })
            .scale_effect(if cx.shown { 1.0 } else { 0.97 })
            .animation(Animation::spring(0.7, 0.82).delay(0.25), cx.shown)
    } else {
        card
    };
    let foot = cx.facts.whisper_freed_bytes.filter(|b| *b > 0).map(|b| {
        let size = art::size_text(b, sage_core::localization::language());
        cx.enter(
            HStack::new(views![
                icon(Icon::Wave, m.s(12.0), p.tx3),
                Text::new(fill(t(Key::WnWhisperFreed), &[("s", &size)])).font(sage_font(m.s(11.5), FontWeight::Regular)).foreground(p.tx3),
            ])
            .spacing(m.s(6.0))
            .padding_edges(Edges::TOP, m.s(10.0)),
            0.9,
            0.0,
            1.0,
            SageMotion::fade(),
        )
    });
    VStack::new(views![card.frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY)), foot]).alignment(HAlign::Center).spacing(0.0).into_view()
}

/// The chat panel at 1:1 with the scripted exchange.
fn chat_card(cx: &Cx, m: &M) -> View {
    let p = palette();
    let s = |v: f64| m.s(v);
    let text = |v: &str, size: f64, w: FontWeight, c: Color| Text::new(v).font(sage_font(s(size), w)).foreground(c);
    let engine_icon = if cx.facts.engine_local { Icon::Mac } else { Icon::Cloud };
    let head = HStack::new(views![
        text(t(Key::ChatTitle), 14.0, FontWeight::Semibold, p.tx),
        Spacer::new(),
        HStack::new(views![
            icon(engine_icon, s(13.0), p.tx3),
            text(&cx.facts.engine_label, 12.0, FontWeight::Medium, p.tx).line_limit(Some(1)),
            icon(Icon::ChevDown, s(11.0), p.tx3),
        ])
        .spacing(s(7.0))
        .padding_edges(Edges::VERTICAL, s(5.0))
        .padding_edges(Edges::HORIZONTAL, s(10.0))
        .background(RoundedRectangle::new(s(8.0)).fill(p.bg2))
        .overlay(RoundedRectangle::new(s(8.0)).stroke_border(p.bd, 1.0)),
    ])
    .padding_edges(Edges::HORIZONTAL, s(16.0))
    .height(s(50.0))
    .max_width_infinity()
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::BOTTOM);

    let spring = || Animation::spring(0.6, 0.8);
    let q = HStack::new(views![
        Spacer::min_length(s(40.0)),
        text(t(Key::WnDemoQ), 13.5, FontWeight::Regular, p.tx)
            .line_spacing(s(2.0))
            .fixed_size_axes(false, true)
            .padding_edges(Edges::VERTICAL, s(9.0))
            .padding_edges(Edges::HORIZONTAL, s(13.0))
            .background(RoundedRectangle::new(s(14.0)).fill(p.bg3)),
    ]);
    let steps = [
        (Icon::FolderOpen, Key::WnDemoS1, Key::WnDemoS1m),
        (Icon::Doc, Key::WnDemoS2, Key::WnDemoS2m),
        (Icon::Edit, Key::WnDemoS3, Key::WnDemoS3m),
    ];
    let step_views: Vec<View> = steps
        .iter()
        .enumerate()
        .map(|(i, (ic, title, meta))| {
            let done = cx.ticks > i;
            // Spinner while running (removed once ticked — no endless loop left behind), then ✓ pops.
            let state: View = if done {
                let ok = icon(Icon::Check, s(14.0), p.ac);
                if cx.motion { appear_pop(ok) } else { ok }
            } else {
                sage_spinner(s(12.0), None).padding(s(1.0))
            };
            let row = HStack::new(views![
                icon(*ic, s(14.0), p.ac),
                text(t(*title), 12.5, FontWeight::Regular, p.tx).line_limit(Some(1)),
                Spacer::min_length(s(6.0)),
                text(t(*meta), 12.5, FontWeight::Regular, p.tx3).line_limit(Some(1)).fixed_size(),
                state.frame(FrameSpec::fixed(s(14.0), s(14.0))).id(("tick", i, done)),
            ])
            .spacing(s(9.0))
            .padding_edges(Edges::VERTICAL, s(7.0))
            .padding_edges(Edges::HORIZONTAL, s(11.0))
            .background(RoundedRectangle::new(s(10.0)).fill(p.bg1))
            .overlay(RoundedRectangle::new(s(10.0)).stroke_border(p.bd, 1.0))
            .padding_edges(Edges::LEADING, s(32.0));
            cx.enter(row, timeline::STEP0 + timeline::STEP_GAP * i as f64, s(8.0), 1.0, Animation::spring(0.42, 0.86))
        })
        .collect();
    // Keep the entire string and its line breaks identical, including frame zero.
    let full = t(Key::WnDemoA);
    let end = if cx.words == 0 { 0 } else { full.match_indices(' ').nth(cx.words - 1).map_or(full.len(), |(i, _)| i) };
    let (visible, rest) = full.split_at(end);
    let answer_text = Text::new(visible).foreground(p.tx) + Text::new(rest).foreground(Color::CLEAR);
    let avatar = icon(Icon::SparkB, s(12.0), p.ac).frame(FrameSpec::fixed(s(22.0), s(22.0))).background(Circle::new().fill(p.acs));
    let answer = HStack::new(views![
        cx.enter(avatar.padding_edges(Edges::TOP, s(1.0)), timeline::ANSWER - 0.04, 0.0, 1.0, SageMotion::fade()),
        answer_text.font(sage_font(s(13.5), FontWeight::Regular)).line_spacing(s(3.0)).fixed_size_axes(false, true),
        Spacer::min_length(0.0),
    ])
    .alignment(VAlign::Top)
    .spacing(s(10.0));
    let change = HStack::new(views![
        icon(Icon::Doc, s(16.0), p.ac).frame(FrameSpec::fixed(s(30.0), s(30.0))).background(RoundedRectangle::new(s(8.0)).fill(p.bg)),
        VStack::new(views![text(t(Key::WnDemoFile), 13.0, FontWeight::Semibold, p.tx), text(t(Key::WnDemoFileMeta), 11.5, FontWeight::Regular, p.tx2)])
            .alignment(HAlign::Leading)
            .spacing(0.0),
        Spacer::min_length(s(6.0)),
        HStack::new(views![icon(Icon::Undo, s(12.0), p.tx), text(t(Key::ChatChangeUndo), 12.0, FontWeight::Medium, p.tx)])
            .spacing(s(5.0))
            .padding_edges(Edges::VERTICAL, s(5.0))
            .padding_edges(Edges::HORIZONTAL, s(10.0))
            .background(RoundedRectangle::new(s(7.0)).fill(p.bg))
            .overlay(RoundedRectangle::new(s(7.0)).stroke_border(p.bd, 1.0))
            .fixed_size(),
    ])
    .spacing(s(10.0))
    .padding_edges(Edges::VERTICAL, s(10.0))
    .padding_edges(Edges::HORIZONTAL, s(12.0))
    .background(RoundedRectangle::new(s(11.0)).fill(p.acs))
    .overlay(RoundedRectangle::new(s(11.0)).stroke_border(p.ac.opacity(0.45), 1.0))
    .padding_edges(Edges::LEADING, s(32.0));
    let afoot = HStack::new(views![icon(engine_icon, s(11.0), p.tx3), text(&cx.facts.engine_label, 11.0, FontWeight::Regular, p.tx3).line_limit(Some(1))])
        .spacing(s(6.0))
        .padding_edges(Edges::LEADING, s(32.0));
    let body = VStack::new({
        let mut v = vec![cx.enter(q, 0.52, s(10.0), 1.0, spring())];
        v.extend(step_views);
        v.push(answer.into_view());
        v.push(cx.enter(change, timeline::CHANGE, s(12.0), 0.96, SageMotion::pop()));
        v.push(cx.enter(afoot, timeline::FOOTER, 0.0, 1.0, SageMotion::fade()));
        v
    })
    .alignment(HAlign::Leading)
    .spacing(s(10.0))
    .padding_edges(Edges::TOP, s(18.0))
    .padding_edges(Edges::HORIZONTAL, s(16.0))
    .padding_edges(Edges::BOTTOM, s(6.0))
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    .clipped();
    let composer = VStack::new(views![
        text(t(Key::ChatPlaceholder), 13.5, FontWeight::Regular, p.tx3).line_limit(Some(1)).padding_edges(Edges::BOTTOM, s(10.0)),
        HStack::new(views![
            HStack::new(views![icon(Icon::Folder, s(12.0), p.ac), text(t(Key::WnDemoScope), 11.5, FontWeight::Regular, p.tx2)])
                .spacing(s(6.0))
                .padding_edges(Edges::VERTICAL, s(4.0))
                .padding_edges(Edges::HORIZONTAL, s(9.0))
                .background(RoundedRectangle::new(s(7.0)).fill(p.bg3)),
            Spacer::new(),
            icon(Icon::Mic, s(15.0), p.tx2).frame(FrameSpec::fixed(s(30.0), s(30.0))),
            icon(Icon::Arrow, s(14.0), p.on_accent)
                .rotation_effect(Angle::degrees(-90.0))
                .frame(FrameSpec::fixed(s(30.0), s(30.0)))
                .background(Circle::new().fill(p.ac)),
        ])
        .spacing(s(8.0)),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    .padding_edges(Edges::VERTICAL, s(10.0))
    .padding_edges(Edges::TRAILING, s(10.0))
    .padding_edges(Edges::LEADING, s(12.0))
    .background(RoundedRectangle::new(s(14.0)).fill(p.bg2))
    .overlay(RoundedRectangle::new(s(14.0)).stroke_border(p.bd, 1.0))
    .padding_edges(Edges::TOP, s(6.0))
    .padding_edges(Edges::HORIZONTAL, s(14.0))
    .padding_edges(Edges::BOTTOM, s(14.0));
    let border = RoundedRectangle::new(s(14.0)).stroke_border(
        LinearGradient::new(
            Gradient::stops(vec![(p.ac.opacity(0.7), 0.0), (p.ac.opacity(0.0), 0.4), (p.ac.opacity(0.0), 0.7), (p.ac.opacity(0.35), 1.0)]),
            UnitPoint::TOP_LEADING,
            UnitPoint::BOTTOM_TRAILING,
        ),
        1.0,
    );
    VStack::new(views![head, body, composer])
        .spacing(0.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .background(RoundedRectangle::new(s(14.0)).fill(p.bg))
        .clip_shape(RoundedRectangle::new(s(14.0)))
        .overlay(RoundedRectangle::new(s(14.0)).stroke_border(p.bd2, 1.0))
        .overlay(border)
        .shadow(p.shadow, p.shadow_radius, 0.0, p.shadow_y)
}

/// ✓ of a ticked step: pops in from ×0.5 (SageMotion.pop).
fn appear_pop(v: View) -> View {
    stateful(move |scope| {
        let on = scope.state(|| false);
        let o = on.clone();
        let s = on.get();
        v.clone()
            .opacity(if s { 1.0 } else { 0.0 })
            .scale_effect(if s { 1.0 } else { 0.5 })
            .animation(SageMotion::pop(), s)
            .on_appear(move || o.set(true))
    })
}

/// 2.0.x release notes (1.1.0 `WhatsNewOverlay`): dimmed window, 560 pt card with «Что нового в Sage
/// <v>», the notes (markdown, scroll above 380 pt) and «Понятно». `notes_markdown` =
/// `sage_core::release_notes::announcement(body, lang)`. Closing (button, scrim, Esc) → `on_close`
/// (the shell calls `UpdaterService::dismiss_whats_new`, which records the version).
pub fn release_notes_card(version: &str, notes_markdown: &str, on_close: Rc<dyn Fn()>) -> View {
    let p = palette();
    let blocks = sage_core::markdown::render_with_ids(notes_markdown);
    let title = format!("{} {version}", t(Key::AppWhatsNewTitle));
    let ok = t(Key::AppWhatsNewOk);
    let (c1, c2) = (on_close.clone(), on_close);
    stateful(move |scope| {
        let notes_h = scope.state(|| 0.0_f64);
        let nh = notes_h.clone();
        let notes = markdown_blocks_view(&blocks, None)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
            .padding_edges(Edges::HORIZONTAL, 24.0)
            .padding_edges(Edges::BOTTOM, 20.0)
            .on_geometry_change(move |s: Size| nh.set_if_changed(s.height));
        let cap = 380.0;
        let h = notes_h.get();
        let close = c1.clone();
        let card = VStack::new(views![
            HStack::new(views![
                spark_mark(19.0, p.ac).frame(FrameSpec::fixed(40.0, 40.0)).background(RoundedRectangle::new(11.0).fill(p.acs)),
                Text::new(&title).font(sage_font(17.0, FontWeight::Semibold)).tracking(-0.2).foreground(p.tx),
                Spacer::min_length(0.0),
            ])
            .spacing(14.0)
            .padding(24.0),
            ScrollView::vertical(notes).shows_indicators(h > cap).frame(FrameSpec::new().height(h.clamp(60.0, cap))),
            Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)),
            HStack::new(views![Spacer::new(), SageButton::new(ok, move || close())])
                .padding_edges(Edges::HORIZONTAL, 24.0)
                .padding_edges(Edges::VERTICAL, 14.0),
        ])
        .alignment(HAlign::Leading)
        .spacing(0.0)
        .frame(FrameSpec::new().width(560.0))
        .background(RoundedRectangle::new(14.0).fill(p.bg2))
        .overlay(RoundedRectangle::new(14.0).stroke_border(p.bd, 1.0))
        .shadow(Color::BLACK.opacity(0.35), 70.0, 0.0, 30.0);
        let scrim_close = c2.clone();
        let esc = c2.clone();
        ZStack::new(views![
            Color::BLACK.opacity(if p.is_dark { 0.5 } else { 0.3 }).into_view().ignores_safe_area().on_tap(move || scrim_close()),
            card,
            Button::new(move || esc(), EmptyView::new()).keyboard_shortcut_cancel().opacity(0.0),
        ])
        .into_view()
    })
}
