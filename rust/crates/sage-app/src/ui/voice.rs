//! Voice input UI (owner SageVoice; specs/04 §3, §7.3–§7.4): the per-chat [`VoiceController`]
//! (dictation state + main-thread hop + event coalescing), the orb overlay with live text
//! ([`voice_overlay`]), the composer mic button ([`mic_button`]) and the Settings/Onboarding row
//! mapping ([`model_row_data`]).
//!
//! Visual target: 1.1.0 `VoiceOrbOverlay.swift` + the live text line (owner decision «live text
//! visible»). Rule 8 decision: the rings and the breathing orb are `repeat_forever` Core Animation
//! loops on transform/opacity only — they run on the render server, never relayout and cost the main
//! thread nothing; with Reduce Motion they are static. Level bars animate their height per reading
//! (`easeInOut 0.18`, 1.1.0), at most one coalesced update per run-loop turn (≤ 30 Hz).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use kit_platform::main_thread::run_on_main;
use kit_ui::prelude::*;
use sage_core::localization::{AppLanguage, Key, t, tr};
use sage_design::prelude::*;
use sage_speech::{
    Deliver, DictationModel, RowState, SpeechObserver, SpeechRow, SpeechService, VoiceAction, VoiceEvent, VoicePhase,
    failure_text,
};

// ── controller ──────────────────────────────────────────────────────────────────────────────────

/// Events waiting for the main thread. Consecutive level / live-text events collapse into the
/// newest one, so a slow main turn never replays a backlog.
#[derive(Default)]
struct Inbox {
    queue: Mutex<Vec<(u64, VoiceEvent)>>,
    scheduled: AtomicBool,
}

impl Inbox {
    fn push(&self, id: u64, ev: VoiceEvent) -> bool {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let replace = matches!(
            (q.last(), &ev),
            (Some((i, VoiceEvent::Level(_))), VoiceEvent::Level(_)) | (Some((i, VoiceEvent::LiveText(_))), VoiceEvent::LiveText(_))
                if *i == id
        );
        if replace {
            q.pop();
        }
        q.push((id, ev));
        !self.scheduled.swap(true, Ordering::AcqRel)
    }

    fn take(&self) -> Vec<(u64, VoiceEvent)> {
        self.scheduled.store(false, Ordering::Release);
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

struct Inner {
    key: u64,
    service: SpeechService,
    model: RefCell<DictationModel>,
    on_action: Rc<dyn Fn(VoiceAction)>,
    inbox: Arc<Inbox>,
    available: Cell<bool>,
    observer: RefCell<Option<SpeechObserver>>,
}

thread_local! {
    /// Main-thread registry: background threads only carry the `u64` key.
    static CONTROLLERS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

fn with_controller(key: u64, f: impl FnOnce(&Rc<Inner>)) {
    let inner = CONTROLLERS.with(|c| c.borrow().get(&key).and_then(Weak::upgrade));
    if let Some(inner) = inner {
        f(&inner);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A panel going away mid-dictation stops it (no final pass).
        let _ = self.model.get_mut().cancel();
        let key = self.key;
        let _ = CONTROLLERS.try_with(|c| c.borrow_mut().remove(&key));
    }
}

/// Dictation of one chat composer (main thread; cheap to clone).
#[derive(Clone)]
pub struct VoiceController(Rc<Inner>);

impl VoiceController {
    /// `on_action` applies [`VoiceAction`]s to the composer: `SetInput` → set the text, `Send` → set
    /// the text and send it (same path as typing), `Toast` → show it (action button opens the URL).
    pub fn new(service: SpeechService, on_action: Rc<dyn Fn(VoiceAction)>) -> VoiceController {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let inner = Rc::new(Inner {
            key,
            available: Cell::new(service.available()),
            service,
            model: RefCell::new(DictationModel::new()),
            on_action,
            inbox: Arc::new(Inbox::default()),
            observer: RefCell::new(None),
        });
        CONTROLLERS.with(|c| c.borrow_mut().insert(key, Rc::downgrade(&inner)));
        // Fix of 1.1.0 bug 1: the mic follows downloads/deletes/selection without a relaunch.
        let observer = inner.service.observe(Arc::new(move || {
            run_on_main(move || {
                with_controller(key, |inner| {
                    let now = inner.service.available();
                    if inner.available.replace(now) != now {
                        invalidate();
                    }
                })
            })
        }));
        *inner.observer.borrow_mut() = Some(observer);
        VoiceController(inner)
    }

    fn deliver(&self) -> Deliver {
        let (inbox, key) = (self.0.inbox.clone(), self.0.key);
        Arc::new(move |id, ev| {
            if inbox.push(id, ev) {
                run_on_main(move || with_controller(key, |inner| VoiceController(inner.clone()).drain()));
            }
        })
    }

    /// Applies pending events on main and re-renders once.
    fn drain(&self) {
        let events = self.0.inbox.take();
        if events.is_empty() {
            return;
        }
        let mut actions = Vec::new();
        {
            let mut m = self.0.model.borrow_mut();
            for (id, ev) in events {
                actions.extend(m.handle(id, ev));
            }
        }
        invalidate();
        for a in actions {
            (self.0.on_action)(a);
        }
    }

    /// The mic button is shown (selection ≠ off, model runs here and is downloaded).
    pub fn available(&self) -> bool {
        self.0.available.get()
    }

    pub fn phase(&self) -> VoicePhase {
        self.0.model.borrow().phase
    }

    /// The overlay covers the chat (and the composer is hidden).
    pub fn shows_overlay(&self) -> bool {
        self.0.model.borrow().shows_overlay()
    }

    /// Mic button: start with the current composer text as prefix (or stop when running).
    pub fn toggle(&self, input: &str) {
        let deliver = self.deliver();
        let started = self.0.model.borrow_mut().toggle(&self.0.service, input, deliver);
        if started {
            invalidate();
        }
    }

    /// ✓ / Return: transcribe and send.
    pub fn confirm(&self) {
        self.0.model.borrow_mut().confirm();
        invalidate();
    }

    /// × / Esc / new chat / clear chat / context or vault switch: restores the typed text, no final pass.
    pub fn cancel(&self) {
        let restore = self.0.model.borrow_mut().cancel();
        invalidate();
        if let Some(text) = restore {
            (self.0.on_action)(VoiceAction::SetInput(text));
        }
    }

    fn snapshot(&self) -> OverlayState {
        let m = self.0.model.borrow();
        OverlayState {
            phase: m.phase,
            levels: m.levels,
            recording_start: m.recording_start,
            live_text: m.live_text.clone(),
        }
    }
}

// ── overlay ─────────────────────────────────────────────────────────────────────────────────────

/// What the overlay renders (one snapshot per render).
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayState {
    pub phase: VoicePhase,
    pub levels: [f32; sage_speech::LEVEL_BARS],
    pub recording_start: Option<Instant>,
    pub live_text: String,
}

/// The orb overlay over the whole chat (`VoiceOrbOverlay`); `EmptyView` when voice is off. The
/// parent animates its insertion (`.transition(opacity)`, `easeOut 0.12`, 1.1.0).
pub fn voice_overlay(voice: &VoiceController) -> View {
    let state = voice.snapshot();
    if state.phase == VoicePhase::Off {
        return EmptyView::new().into_view();
    }
    let (cancel, confirm) = (voice.clone(), voice.clone());
    let motion = !kit_platform::workspace::reduce_motion();
    voice_overlay_body(&palette(), &state, motion, Instant::now(), Rc::new(move || cancel.cancel()), Rc::new(move || confirm.confirm()))
        .transition(Transition::opacity())
}

/// Overlay at a given state (previews, visual diff). `motion` = start the CA loops.
pub fn voice_overlay_body(
    p: &ThemePalette,
    s: &OverlayState,
    motion: bool,
    now: Instant,
    on_cancel: Rc<dyn Fn()>,
    on_confirm: Rc<dyn Fn()>,
) -> View {
    let title = match s.phase {
        VoicePhase::Permission => t(Key::ChatPerm),
        VoicePhase::Transcribing => t(Key::ChatTranscribing),
        _ => t(Key::ChatVoiceTitle),
    };
    let mut column = vec![
        orb(p, s, motion).padding_edges(Edges::BOTTOM, 24.0),
        Text::new(title).sage_type(SageTextStyle::H2).foreground(p.tx).into_view(),
    ];
    let live = !s.live_text.is_empty();
    if live {
        // Live recognized text (2.0): tail always visible, at most 3 lines.
        column.push(
            Text::new(&s.live_text)
                .font(sage_font(13.0, FontWeight::Regular))
                .foreground(p.tx2)
                .multiline_text_alignment(TextAlignment::Center)
                .line_spacing(2.0)
                .line_limit(Some(3))
                .truncation_mode(TruncationMode::Head)
                .frame(FrameSpec::new().max_width(320.0))
                .padding_edges(Edges::TOP, 7.0)
                .padding_edges(Edges::BOTTOM, 8.0)
                .id("voice-live"),
        );
    }
    if s.phase != VoicePhase::Transcribing {
        if !live {
            column.push(
                Text::new(t(Key::ChatVoiceHint))
                    .font(sage_font(13.0, FontWeight::Regular))
                    .foreground(p.tx2)
                    .multiline_text_alignment(TextAlignment::Center)
                    .frame(FrameSpec::new().max_width(280.0))
                    .line_spacing(2.0)
                    .padding_edges(Edges::TOP, 7.0)
                    .padding_edges(Edges::BOTTOM, 8.0)
                    .id("voice-hint"),
            );
        }
        column.push(timer(p, s.recording_start, now).padding_edges(Edges::BOTTOM, 26.0));
        let (cancel_label, confirm_label) = (t(Key::ChatVoiceCancel), t(Key::ChatVoiceConfirm));
        column.push(
            HStack::new(views![
                circle_button(p, "xmark", false, 50.0, on_cancel).keyboard_shortcut_cancel().help(cancel_label),
                circle_button(p, "checkmark", true, 62.0, on_confirm).keyboard_shortcut_default().help(confirm_label),
            ])
            .spacing(16.0)
            .into_view(),
        );
        column.push(
            Text::new(format!("✕ {cancel_label} · ✓ {confirm_label}"))
                .font(sage_font(11.0, FontWeight::Regular))
                .foreground(p.tx3)
                .padding_edges(Edges::TOP, 16.0),
        );
    }
    ZStack::new(views![
        Rectangle::new()
            .fill(LinearGradient::new(
                Gradient::colors(vec![p.bg.opacity(0.96), p.bg.opacity(0.99)]),
                UnitPoint::TOP,
                UnitPoint::BOTTOM,
            ))
            .content_shape(Rectangle::new())
            .on_tap(|| {}),
        VStack::new(column).spacing(0.0),
    ])
    .into_view()
}

fn orb(p: &ThemePalette, s: &OverlayState, motion: bool) -> View {
    let (ac, on_accent) = (p.ac, p.on_accent);
    let content = if s.phase == VoicePhase::Listening { bars(on_accent, &s.levels) } else { sage_spinner(26.0, Some(on_accent)) };
    stateful(move |scope| {
        let on = scope.state(|| false);
        let start = on.clone();
        let expanded = on.get();
        let rings: Vec<View> = (0..2)
            .map(|i| {
                Circle::new()
                    .stroke_border(ac.opacity(0.3), 1.5)
                    .frame(FrameSpec::fixed(144.0, 144.0))
                    .scale_effect(if expanded { 1.6 } else { 0.85 })
                    .opacity(if expanded { 0.0 } else { 0.7 })
                    .animation(Animation::ease_out(2.4).repeat_forever(false).delay(f64::from(i) * 1.2), expanded)
            })
            .collect();
        let core = Circle::new()
            .fill(ac)
            .frame(FrameSpec::fixed(120.0, 120.0))
            .overlay(
                RadialGradient::new(
                    Gradient::colors(vec![Color::WHITE.opacity(0.5), Color::CLEAR]),
                    UnitPoint::new(0.36, 0.30),
                    2.0,
                    56.0,
                )
                .clip_shape(Circle::new()),
            )
            .shadow(ac.opacity(0.55), 30.0, 0.0, 0.0)
            .scale_effect(if expanded { 1.08 } else { 1.0 })
            .animation(Animation::ease_in_out(2.2).repeat_forever(true), expanded)
            .overlay(content.clone());
        let mut layers = rings;
        layers.push(core);
        ZStack::new(layers).frame(FrameSpec::fixed(172.0, 172.0)).on_appear(move || {
            if motion {
                start.set(true);
            }
        })
    })
}

fn bars(color: Color, levels: &[f32; sage_speech::LEVEL_BARS]) -> View {
    let items: Vec<View> = levels
        .iter()
        .map(|&lvl| {
            let h = (f64::from(lvl) * 46.0).max(8.0);
            Capsule::new()
                .fill(color)
                .frame(FrameSpec::fixed(4.0, h))
                .animation(Animation::ease_in_out(0.18), (h * 100.0) as i64)
        })
        .collect();
    HStack::new(items).spacing(4.0).frame(FrameSpec::new().height(46.0)).into_view()
}

/// «m:ss» since `start` (`TimelineView(.periodic(by: 1))`); static «0:00» before Listening.
fn timer(p: &ThemePalette, start: Option<Instant>, now: Instant) -> View {
    let color = p.ac;
    let font = sage_font(12.0, FontWeight::Semibold).monospaced_digit();
    let Some(start) = start else {
        return Text::new("0:00").font(font).foreground(color).into_view();
    };
    let first = sage_core::formatting::elapsed_clock(now.saturating_duration_since(start).as_secs() as i64);
    stateful(move |scope| {
        let tick = scope.state(|| 0u64);
        let t = tick.clone();
        scope.retained(move || Timer::repeating(1.0, move || t.update(|v| *v += 1)));
        let label = if tick.get() == 0 {
            first.clone()
        } else {
            sage_core::formatting::elapsed_clock(Instant::now().saturating_duration_since(start).as_secs() as i64)
        };
        Text::new(label).font(font.clone()).foreground(color)
    })
}

/// `VoiceCircleButton`: × outline 50 pt / ✓ filled accent 62 pt, hover scale 1.06 (`SageMotion.quick`).
fn circle_button(p: &ThemePalette, symbol: &'static str, filled: bool, size: f64, action: Rc<dyn Fn()>) -> View {
    let p = *p;
    stateful(move |scope| {
        let hovering = scope.state(|| false);
        let hover = hovering.get();
        let h = hovering.clone();
        let icon = Image::system(symbol)
            .font(Font::system(if filled { 20.0 } else { 17.0 }, if filled { FontWeight::Bold } else { FontWeight::Medium }))
            .foreground(if filled { p.on_accent } else if hover { p.tx } else { p.tx2 })
            .frame(FrameSpec::fixed(size, size));
        let background = if filled {
            Circle::new().fill(p.ac).into_view()
        } else {
            Circle::new()
                .fill(if hover { p.bgh } else { Color::CLEAR })
                .overlay(Circle::new().stroke_border(if hover { p.bd2 } else { p.bd }, 1.0))
                .into_view()
        };
        let label = icon
            .background(background)
            .shadow(
                if filled { p.ac.opacity(if hover { 0.6 } else { 0.4 }) } else { Color::CLEAR },
                if filled { 14.0 } else { 0.0 },
                0.0,
                if filled { 6.0 } else { 0.0 },
            )
            .scale_effect(if hover { 1.06 } else { 1.0 })
            .content_shape(Circle::new());
        let action = action.clone();
        Button::new(move || action(), label)
            .button_style(ButtonStyle::Plain)
            .on_hover(move |inside| h.set(inside))
            .animation(SageMotion::quick(), hover)
    })
}

// ── mic button ──────────────────────────────────────────────────────────────────────────────────

/// Composer mic button (1.1.0 `iconButton("mic")`: 16 pt, 34×34, `Radius.md`; active → `ac` on
/// `acs`). Hidden (EmptyView) while voice input is unavailable. `input` returns the composer text.
pub fn mic_button(voice: &VoiceController, input: impl Fn() -> String + 'static) -> View {
    if !voice.available() {
        return EmptyView::new().into_view();
    }
    let active = voice.phase() != VoicePhase::Off;
    let v = voice.clone();
    mic_button_body(&palette(), active, Rc::new(move || v.toggle(&input())))
}

pub fn mic_button_body(p: &ThemePalette, active: bool, on_tap: Rc<dyn Fn()>) -> View {
    let label = Image::system("mic")
        .font(Font::system(16.0, FontWeight::Regular))
        .foreground(if active { p.ac } else { p.tx2 })
        .frame(FrameSpec::fixed(34.0, 34.0))
        .background(RoundedRectangle::new(Radius::MD).fill(if active { p.acs } else { Color::CLEAR }))
        .content_shape(RoundedRectangle::new(Radius::MD));
    Button::new(move || on_tap(), label).button_style(ButtonStyle::Plain).into_view()
}

// ── Settings / Onboarding rows ──────────────────────────────────────────────────────────────────

/// Pure row data for the shared model-row component (`ui::engine_switcher::model_row`, SageEngines).
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechRowView {
    pub id: &'static str,
    pub title: &'static str,
    /// Description, or «Apple Silicon only» when the model cannot run here.
    pub subtitle: String,
    pub size_bytes: u64,
    /// «Recommended».
    pub recommended: bool,
    pub selected: bool,
    /// false = dimmed, no actions (Intel TinyASR).
    pub available: bool,
    pub state: RowState,
    /// «12,3 / 37 МБ» while downloading (honest bytes).
    pub progress: Option<String>,
    /// Localized failure text.
    pub error: Option<String>,
}

/// Maps a [`SpeechRow`] for display in `lang`.
pub fn model_row_data(row: &SpeechRow, lang: AppLanguage) -> SpeechRowView {
    let subtitle = if row.available {
        tr(lang, row.spec.description).to_owned()
    } else {
        tr(lang, Key::SpeechAppleSiliconOnly).to_owned()
    };
    let error = match &row.state {
        RowState::Failed(e) => Some(failure_text(e, lang)),
        _ => None,
    };
    SpeechRowView {
        id: row.spec.id,
        title: row.spec.name,
        subtitle,
        size_bytes: row.spec.size_bytes,
        recommended: row.recommended,
        selected: row.selected,
        available: row.available,
        progress: row.state.progress_label(lang),
        state: row.state.clone(),
        error,
    }
}
