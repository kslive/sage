//! Onboarding 2.0 — concept B «Живое превью» (owner-approved mockup
//! `docs/rust-port/mockups/first-run/onboarding-b.html`, storyboards `ob-b-*`): on the left the form with
//! a labeled step rail (Язык → Папка → ИИ → Голос → Готово) and pinned nav buttons; on the right a live
//! miniature of the Sage window that assembles itself from the user's choices (language → the picked
//! folder's real tree → the chosen engine answering a scripted «ПРИМЕР» about that folder → voice →
//! download state). «Открыть Sage» grows the miniature into the window (hand-off), then the shell swaps
//! in the real main window.
//!
//! Behaviour = 1.1.0 `OnboardingViewModel.swift` (5 steps, Back on steps 2–4, sequential downloads with
//! retry, `finish()` writes the vault, the model ids and `sage.onboarded`) + 2.0: engine choice
//! «На Mac | DeepSeek | GLM» with key validation (`EngineStore::set_key`), TinyASR/GigaAM/none (Intel:
//! TinyASR dimmed), honest byte progress for both models, nothing to download → straight to «Всё готово!».
//!
//! Motion (SageMotion curves, mockup `proto.js`): step change = old pane out (ease-in 0.16 s, −18 pt,
//! fade) while the new one slides in (spring 0.42/0.86 from +24 pt, 60 ms) and its rows rise 6 pt in a
//! 28 ms ladder; first launch = staggered entrance (≈ 1.2 s, once); preview elements appear when their
//! feature is new; hand-off = left panel out (ease-in 0.24 s, −40 pt) + the miniature's frame grows to the
//! window (spring 0.6/0.9, 80 ms). Every animation is a one-shot Core Animation transaction; the only loop
//! is the background blob (render server). Reduce Motion (`motion = false`): final states, no hand-off
//! animation.

pub mod art;
pub mod flow;
pub mod folder;
mod preview;
mod steps;
mod story;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use kit_cloud::CloudProvider;
use kit_platform::http::CancelToken;
use kit_platform::main_thread::run_on_main;
use kit_platform::prefs::Defaults;
use kit_ui::prelude::*;
use sage_ai::engine::{AiEngine, EngineStore};
use sage_ai::models::ModelGroup;
use sage_core::localization::{self, AppLanguage, Key, tr};
use sage_core::settings::SettingsOn;
use sage_design::prelude::*;
use sage_speech::{Selection, SpeechService};

use art::{BtnSize, Icon, icon};
use flow::{DlKind, Flow, ItemState, KeyCheck, KeyProblem, NavTitle, Step, Voice};
use folder::FolderInfo;

pub use steps::speech_option;

/// Services the onboarding drives (the shell passes the app's instances; tests pass scratch ones).
#[derive(Clone)]
pub struct OnboardingDeps {
    pub engines: EngineStore,
    pub speech: SpeechService,
    /// The app's defaults domain (`prefs::standard()`; tests: a scratch suite shared with the services).
    pub defaults: &'static Defaults,
    /// `!kit_platform::workspace::reduce_motion()`.
    pub motion: bool,
    /// Folder picker (`pick_folder_panel` in the app; tests inject a path).
    pub pick_folder: Rc<dyn Fn() -> Option<PathBuf>>,
    /// Physical memory of this Mac (models that need more are dimmed with «нужно N ГБ памяти»).
    pub physical_memory: u64,
}

/// Result of a finished onboarding (the settings are already written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingOutcome {
    pub vault: PathBuf,
    /// A «Попробуйте спросить» prompt the user clicked: open the chat and ask it.
    pub first_prompt: Option<String>,
}

/// `NSOpenPanel` for folders, prompt «Выбрать папку» (1.1.0 `pickFolder`). Live QA (`SAGE_QA=1`) never
/// shows the panel: it answers `SAGE_QA_PICK_FOLDER` (absolute path) or nothing.
pub fn pick_folder_panel() -> Option<PathBuf> {
    if std::env::var_os("SAGE_QA").is_some_and(|v| v == "1") {
        return std::env::var_os("SAGE_QA_PICK_FOLDER").map(PathBuf::from).filter(|p| p.is_absolute());
    }
    let opts = kit_ui::appkit::open_panel::OpenPanelOptions::folder(localization::t(Key::ObChooseFolder));
    kit_ui::appkit::open_panel::open_panel(&opts).and_then(|v| v.into_iter().next())
}

/// Physical memory (`ProcessInfo.physicalMemory`).
pub fn physical_memory() -> u64 {
    let mut v: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: `hw.memsize` is a u64 sysctl; `v`/`len` are valid for writes.
    let ok = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), (&mut v as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) } == 0;
    if ok { v } else { 16_000_000_000 }
}

unsafe extern "C" {
    fn sysctlbyname(name: *const std::ffi::c_char, oldp: *mut std::ffi::c_void, oldlenp: *mut usize, newp: *mut std::ffi::c_void, newlen: usize) -> i32;
}

/// Release the preview after its final acknowledgement and the short exit.
pub const HANDOFF: f64 = 0.62;

/// The onboarding screen (full window, under the titlebar).
pub fn onboarding_view(deps: OnboardingDeps, on_finish: Rc<dyn Fn(OnboardingOutcome)>) -> View {
    stateful(move |scope| {
        let ctl = scope.retained(|| Ctl::new(deps.clone(), on_finish.clone()));
        let entered = scope.state(|| !deps.motion);
        let e = entered.clone();
        let ctl = Ctl(ctl.0.clone());
        let entered = entered.get();
        GeometryReader::new(move |geo: &GeometryProxy| body(&ctl, geo.size(), entered))
            .ignores_safe_area()
            .on_appear(move || e.set(true))
    })
}

// ── controller ──────────────────────────────────────────────────────────────────────────────────

pub(crate) struct Inner {
    key: u64,
    deps: OnboardingDeps,
    on_finish: Rc<dyn Fn(OnboardingOutcome)>,
    flow: RefCell<Flow>,
    /// Pane generation (identity of the current step pane).
    pane_gen: Cell<u64>,
    /// Only mount the supplementary model metrics once the new form is on screen.
    appeared_gen: Cell<Option<u64>>,
    handoff: Cell<bool>,
    handoff_timer: RefCell<Option<Timer>>,
    first_prompt: RefCell<Option<String>>,
    /// Folder scans: only the newest result counts.
    scan_gen: Cell<u64>,
    refresh_scheduled: Arc<AtomicBool>,
    models_sub: RefCell<Option<sage_ai::Subscription>>,
    engine_sub: RefCell<Option<sage_ai::Subscription>>,
    speech_obs: RefCell<Option<sage_speech::SpeechObserver>>,
}

thread_local! {
    /// Main-thread registry: worker threads only carry the `u64` key.
    static CONTROLLERS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

fn with_ctl(key: u64, f: impl FnOnce(Ctl)) {
    if let Some(inner) = CONTROLLERS.with(|c| c.borrow().get(&key).and_then(Weak::upgrade)) {
        f(Ctl(inner));
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let key = self.key;
        let _ = CONTROLLERS.try_with(|c| c.borrow_mut().remove(&key));
    }
}

/// The onboarding controller (main thread, cheap clone).
#[derive(Clone)]
pub(crate) struct Ctl(Rc<Inner>);

impl Ctl {
    fn new(deps: OnboardingDeps, on_finish: Rc<dyn Fn(OnboardingOutcome)>) -> Ctl {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let settings = SettingsOn::new(deps.defaults);
        let lang = settings.language();
        localization::set_language(lang);
        let llm = default_llm(&deps);
        let voice = match deps.speech.selection() {
            Selection::Off => Voice::Off,
            Selection::Model(id) if sage_speech::catalog::is_available(id) => Voice::Model(id),
            Selection::Model(_) => Voice::Model(sage_speech::catalog::default_id()),
        };
        let mut flow = Flow::new(lang, llm, voice);
        let snap = deps.engines.snapshot();
        for p in CloudProvider::ALL {
            let c = snap.cloud(p);
            if c.has_key {
                let pick = flow.cloud_mut(p);
                pick.check = KeyCheck::Active;
                pick.models = c.models.clone();
                pick.model = c.model.clone();
                pick.region = c.region;
            }
        }
        let inner = Rc::new(Inner {
            key,
            deps,
            on_finish,
            flow: RefCell::new(flow),
            pane_gen: Cell::new(0),
            appeared_gen: Cell::new(None),
            handoff: Cell::new(false),
            handoff_timer: RefCell::new(None),
            first_prompt: RefCell::new(None),
            scan_gen: Cell::new(0),
            refresh_scheduled: Arc::new(AtomicBool::new(false)),
            models_sub: RefCell::new(None),
            engine_sub: RefCell::new(None),
            speech_obs: RefCell::new(None),
        });
        CONTROLLERS.with(|c| c.borrow_mut().insert(key, Rc::downgrade(&inner)));
        let ctl = Ctl(inner);
        ctl.subscribe();
        ctl.refresh_plan();
        ctl
    }

    fn subscribe(&self) {
        let (key, flag) = (self.0.key, self.0.refresh_scheduled.clone());
        let poke: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !flag.swap(true, Ordering::AcqRel) {
                run_on_main(move || with_ctl(key, |c| c.refresh_services()));
            }
        });
        let p1 = poke.clone();
        *self.0.models_sub.borrow_mut() = Some(self.0.deps.engines.models().subscribe(Arc::new(move |_, _| p1())));
        let p2 = poke.clone();
        *self.0.engine_sub.borrow_mut() = Some(self.0.deps.engines.subscribe(Arc::new(move |_| p2())));
        *self.0.speech_obs.borrow_mut() = Some(self.0.deps.speech.observe(poke));
        for p in CloudProvider::ALL {
            if self.flow().cloud(p).check == KeyCheck::Active && self.flow().cloud(p).models.is_empty() {
                self.0.deps.engines.refresh_models(p);
            }
        }
    }

    pub(crate) fn flow(&self) -> std::cell::Ref<'_, Flow> {
        self.0.flow.borrow()
    }

    fn update(&self, f: impl FnOnce(&mut Flow)) {
        f(&mut self.0.flow.borrow_mut());
        invalidate();
    }

    pub(crate) fn deps(&self) -> &OnboardingDeps {
        &self.0.deps
    }

    pub(crate) fn motion(&self) -> bool {
        self.0.deps.motion
    }

    pub(crate) fn pane_gen(&self) -> u64 {
        self.0.pane_gen.get()
    }

    /// Service change (any thread → coalesced to one main-thread pass).
    fn refresh_services(&self) {
        self.0.refresh_scheduled.store(false, Ordering::Release);
        let snap = self.0.deps.engines.snapshot();
        {
            let mut f = self.0.flow.borrow_mut();
            for p in CloudProvider::ALL {
                let c = snap.cloud(p);
                let pick = f.cloud_mut(p);
                if pick.check == KeyCheck::Active && pick.models.is_empty() && !c.models.is_empty() {
                    pick.models = c.models.clone();
                }
            }
        }
        if self.flow().step == Step::Setup {
            self.refresh_downloads();
        } else {
            self.refresh_plan();
        }
        invalidate();
    }

    /// Recomputes what «Скачать и продолжить» would download.
    fn refresh_plan(&self) {
        let d = &self.0.deps;
        let mut f = self.0.flow.borrow_mut();
        let llm = d.engines.models().spec(f.llm);
        let (installed, name, size) =
            llm.map_or((true, "", 0), |s| (d.engines.models().state(s.id).is_installed(), s.name, s.size_bytes));
        let asr = match f.voice {
            Voice::Model(id) => {
                let rows = d.speech.rows();
                rows.models
                    .iter()
                    .find(|r| r.spec.id == id && r.available)
                    .map(|r| (r.spec.name, r.spec.size_bytes, r.state == sage_speech::RowState::Ready))
            }
            Voice::Off => None,
        };
        f.plan = f.plan_for(installed, name, size, asr);
    }

    /// Service states of the planned items → flow; starts the next queued item (sequential).
    fn refresh_downloads(&self) {
        let d = &self.0.deps;
        let lang = self.flow().lang;
        let rows = d.speech.rows();
        let states: Vec<ItemState> = self
            .flow()
            .plan
            .iter()
            .map(|it| match it.kind {
                DlKind::Llm(id) => ItemState::of_model(&d.engines.models().state(id)),
                DlKind::Asr(id) => rows
                    .models
                    .iter()
                    .find(|r| r.spec.id == id)
                    .map_or(ItemState::Queued, |r| ItemState::of_speech(&r.state, lang)),
            })
            .collect();
        self.0.flow.borrow_mut().set_states(states, Instant::now());
        let next = {
            let f = self.flow();
            f.next_to_start().filter(|i| f.states[*i] == ItemState::Queued).map(|i| f.plan[i].kind)
        };
        if let Some(kind) = next {
            self.start(kind);
        }
    }

    fn start(&self, kind: DlKind) {
        match kind {
            DlKind::Llm(id) => self.0.deps.engines.models().download(id),
            DlKind::Asr(id) => self.0.deps.speech.download(id),
        }
    }

    // ── intents ─────────────────────────────────────────────────────────────────────────────────

    pub(crate) fn set_language(&self, l: AppLanguage) {
        SettingsOn::new(self.0.deps.defaults).set_language(l);
        self.update(|f| f.lang = l);
    }

    pub(crate) fn pick_folder(&self) {
        let Some(path) = (self.0.deps.pick_folder)() else { return };
        let scan = self.0.scan_gen.get() + 1;
        self.0.scan_gen.set(scan);
        self.update(|f| f.scanning = true);
        let key = self.0.key;
        std::thread::Builder::new()
            .name("sage-onboarding-scan".into())
            .spawn(move || {
                let res = FolderInfo::scan(&path);
                run_on_main(move || {
                    with_ctl(key, |c| {
                        if c.0.scan_gen.get() != scan {
                            return;
                        }
                        c.update(|f| {
                            f.scanning = false;
                            if let Ok(info) = res {
                                f.folder = Some(info);
                            }
                        });
                    })
                });
            })
            .expect("spawn folder scan");
    }

    pub(crate) fn set_engine(&self, e: AiEngine) {
        self.update(|f| f.engine = e);
        self.refresh_plan();
    }

    pub(crate) fn set_llm(&self, id: &'static str) {
        self.update(|f| f.llm = id);
        self.refresh_plan();
    }

    pub(crate) fn set_voice(&self, v: Voice) {
        self.update(|f| f.voice = v);
        self.refresh_plan();
    }

    pub(crate) fn set_key_input(&self, p: CloudProvider, text: String) {
        self.update(|f| {
            let pick = f.cloud_mut(p);
            if pick.input != text {
                pick.input = text;
                if matches!(pick.check, KeyCheck::Invalid(_)) {
                    pick.check = KeyCheck::Unverified;
                }
            }
        });
    }

    pub(crate) fn set_cloud_model(&self, p: CloudProvider, id: String) {
        self.update(|f| f.cloud_mut(p).model = Some(id));
    }

    /// «Проверить и сохранить»: `EngineStore::set_key` on a worker (validates with `GET /models`, GLM
    /// region auto-detect, stores the key + model). A rejected key changes nothing.
    pub(crate) fn verify_key(&self, p: CloudProvider) {
        let key_text = {
            let f = self.flow();
            let pick = f.cloud(p);
            if pick.input.trim().is_empty() || pick.check == KeyCheck::Checking {
                return;
            }
            pick.input.trim().to_owned()
        };
        self.update(|f| f.cloud_mut(p).check = KeyCheck::Checking);
        let (engines, key) = (self.0.deps.engines.clone(), self.0.key);
        std::thread::Builder::new()
            .name("sage-onboarding-key".into())
            .spawn(move || {
                let res = engines.set_key(p, &key_text, &CancelToken::new());
                run_on_main(move || {
                    with_ctl(key, |c| {
                        c.update(|f| {
                            let pick = f.cloud_mut(p);
                            match res {
                                Ok(info) => {
                                    pick.check = KeyCheck::Active;
                                    pick.models = info.models;
                                    pick.region = info.region;
                                    pick.input.clear();
                                    if pick.model.as_ref().is_some_and(|m| !pick.models.contains(m)) {
                                        pick.model = None;
                                    }
                                }
                                Err(e) => pick.check = KeyCheck::Invalid(KeyProblem::of(&e)),
                            }
                        });
                        c.refresh_plan();
                    })
                });
            })
            .expect("spawn key check");
    }

    /// «Продолжить» / «Скачать и продолжить» / «Открыть Sage».
    pub(crate) fn next(&self) {
        let (step, can) = {
            let f = self.flow();
            (f.step, f.can_advance())
        };
        if !can {
            return;
        }
        match step {
            Step::Setup => self.finish(None),
            s => self.go(s.next()),
        }
    }

    pub(crate) fn back(&self) {
        let step = self.flow().step;
        if matches!(step, Step::Folder | Step::Ai | Step::Voice) {
            self.go(step.prev());
        }
    }

    fn go(&self, to: Step) {
        // One generation owns the form and preview. No deferred second
        // commit or outgoing copy can reappear when a tap is reversed.
        let from = self.flow().step;
        if from == to || self.0.handoff.get() {
            return;
        }
        let dir = if to > from { 1 } else { -1 };
        self.0.pane_gen.set(self.0.pane_gen.get() + 1);
        if to == Step::Setup {
            self.refresh_plan();
        }
        self.update(|f| {
            f.step = to;
            f.dir = dir;
            if to == Step::Setup {
                f.states = vec![ItemState::Queued; f.plan.len()];
                f.speed.reset();
            }
        });
        if to == Step::Setup {
            self.refresh_downloads();
        }
    }

    /// «Повторить загрузку»: restarts the failed item (finished files are kept by the services).
    pub(crate) fn retry(&self) {
        let kind = {
            let f = self.flow();
            f.next_to_start().map(|i| f.plan[i].kind)
        };
        if let Some(kind) = kind {
            self.0.flow.borrow_mut().speed.reset();
            self.start(kind);
            self.refresh_downloads();
            invalidate();
        }
    }

    /// Writes the 1.1.0 keys (+ 2.0 engine/speech) and hands off to the shell. `prompt` = a clicked
    /// «Попробуйте спросить» question.
    pub(crate) fn finish(&self, prompt: Option<String>) {
        if self.0.handoff.get() {
            return;
        }
        let Some(vault) = self.flow().folder.as_ref().map(|f| f.path.clone()) else { return };
        if !self.flow().is_ready() {
            return;
        }
        self.write_settings(&vault);
        *self.0.first_prompt.borrow_mut() = prompt;
        self.0.handoff.set(true);
        let outcome = OnboardingOutcome { vault, first_prompt: self.0.first_prompt.borrow().clone() };
        if self.motion() {
            invalidate();
            let (key, done) = (self.0.key, Rc::new(RefCell::new(Some(outcome))));
            *self.0.handoff_timer.borrow_mut() = Some(Timer::once(HANDOFF, move || {
                if let Some(o) = done.borrow_mut().take() {
                    with_ctl(key, |c| (c.0.on_finish)(o));
                }
            }));
        } else {
            (self.0.on_finish)(outcome);
        }
    }

    /// `OnboardingViewModel.finish()` + 2.0: vault (path + plain bookmark), the local model id
    /// (always explicit), the speech choice, the cloud model pick, the engine, `sage.language`,
    /// `sage.whatsnew.version` = this version (fresh installs never see What's New) and
    /// `sage.onboarded = true` last.
    fn write_settings(&self, vault: &std::path::Path) {
        let d = &self.0.deps;
        let s = SettingsOn::new(d.defaults);
        let f = self.flow();
        s.set_vault(vault);
        s.set_llm_model(f.llm);
        d.speech.select(match f.voice {
            Voice::Model(id) => Selection::Model(id),
            Voice::Off => Selection::Off,
        });
        if let Some(p) = f.engine.cloud()
            && let Some(m) = &f.cloud(p).model
        {
            d.engines.set_cloud_model(p, m);
        }
        let snap = d.engines.snapshot();
        if snap.selected != f.engine || snap.selected_implicitly {
            d.engines.select(f.engine);
        }
        s.set_language(f.lang);
        s.set_whats_new_version(Some(sage_core::APP_VERSION));
        s.set_onboarded(true);
    }
}

/// Preselected local model: the stored choice when it is a new-generation catalog model of this
/// service, else the recommended one (first catalog model otherwise — tests use fixture catalogs).
fn default_llm(deps: &OnboardingDeps) -> &'static str {
    let cat = deps.engines.models().config().catalog;
    let stored = SettingsOn::new(deps.defaults).llm_model_stored();
    if let Some(s) = stored.and_then(|id| cat.iter().find(|m| m.id == id && !m.is_previous_gen())) {
        return s.id;
    }
    cat.iter()
        .find(|m| m.group == ModelGroup::Recommended)
        .or_else(|| cat.iter().find(|m| !m.is_previous_gen()))
        .or(cat.first())
        .map_or(sage_ai::models::catalog::DEFAULT_ID, |m| m.id)
}

// ── layout ──────────────────────────────────────────────────────────────────────────────────────

/// Width of the form column (`clamp(480px, 46%, 540px)`).
pub fn left_width(w: f64) -> f64 {
    (w * 0.46).clamp(480.0, 540.0)
}

/// Maximum preview size. The text is laid out in points at the actual width.
pub const PV: Size = Size { width: 660.0, height: 500.0 };

/// Width relative to PV and origin of the live preview in the right column.
pub fn preview_frame(win: Size) -> (f64, Point) {
    let lw = left_width(win.width);
    let rw = (win.width - lw).max(1.0);
    let width = (rw - 2.0 * (rw * 0.055).clamp(24.0, 40.0)).round().clamp(1.0, PV.width);
    let height = preview_height(win);
    let origin = Point::new((lw + (rw - width) * 0.5).round(), ((win.height - height) * 0.5 - 24.0).round());
    (width / PV.width, origin)
}

fn preview_height(win: Size) -> f64 {
    (win.height - 160.0).clamp(1.0, PV.height)
}

/// Shared per-render context of the step and preview builders.
#[derive(Clone)]
pub(crate) struct Cx {
    pub ctl: Ctl,
    pub p: ThemePalette,
    pub lang: AppLanguage,
}

impl Cx {
    pub fn t(&self, k: Key) -> &'static str {
        tr(self.lang, k)
    }
}

fn body(ctl: &Ctl, win: Size, entered: bool) -> View {
    let cx = Cx { ctl: ctl.clone(), p: palette(), lang: ctl.flow().lang };
    let p = cx.p;
    let motion = ctl.motion();
    let handoff = ctl.0.handoff.get();
    let lw = left_width(win.width);
    let (k, origin) = preview_frame(win);
    let preview_size = Size::new((PV.width * k).round(), preview_height(win));

    // Right column: OnboardingBackground (blob loop on the render server; static under Reduce Motion)
    // + the aura behind the miniature.
    let bg = if motion { onboarding_background() } else { onboarding_background_body(&p, false) };
    let aura_side = preview_size.width;
    let aura = Rectangle::new()
        .fill(RadialGradient::new(
            Gradient::colors(vec![p.ac.opacity(if p.is_dark { 0.22 } else { 0.14 }), Color::CLEAR]),
            UnitPoint::CENTER,
            0.0,
            aura_side * 0.75,
        ))
        .frame(FrameSpec::fixed(aura_side * 1.6, preview_size.height * 1.8))
        .offset(origin.x - lw - aura_side * 0.3, origin.y - preview_size.height * 0.4)
        .allows_hit_testing(false);
    let right = ZStack::new(views![bg, aura])
        .alignment(Alignment::TOP_LEADING)
        .frame(FrameSpec::fixed((win.width - lw).max(0.0), win.height))
        .clipped()
        .opacity(if entered { 1.0 } else { 0.0 })
        .animation(Animation::ease_out(0.5), entered)
        .offset(lw, 0.0);

    let left = left_panel(&cx, lw, win.height, entered)
        .opacity(if handoff { 0.0 } else { 1.0 })
        .offset(if handoff { -40.0 } else { 0.0 }, 0.0)
        .animation(Animation::ease_in(0.24), handoff);

    // Do not resize a rasterized conversation into a full window during
    // hand-off. Keep glyphs at 1:1 and let the real shell take over.
    let step = ctl.flow().step;
    let pv = preview::preview(&cx, preview_size, step, handoff)
        .frame(FrameSpec::fixed(preview_size.width, preview_size.height))
        .clip_shape(RoundedRectangle::new(12.0))
        .overlay(RoundedRectangle::new(12.0).stroke_border(p.bd2, 1.0))
        // Keep the window shadow on its outer silhouette. Distributing it
        // through the clipped conversation would consume the glyph masks.
        .compositing_group()
        .shadow(Color::BLACK.opacity(if p.is_dark { 0.45 } else { 0.13 }), 35.0, 0.0, 30.0)
        .offset(origin.x, origin.y);
    let pv = if motion {
        pv.opacity(if entered { 1.0 } else { 0.65 })
            .offset(0.0, if entered { 0.0 } else { 10.0 })
            .animation(Animation::ease_out(0.32), entered)
            .opacity(if handoff { 0.0 } else { 1.0 })
            .offset(if handoff { -16.0 } else { 0.0 }, 0.0)
            .animation(Animation::ease_in_out(0.26).delay(0.35), handoff)
    } else {
        pv
    };

    let details = if !motion || ctl.0.appeared_gen.get() == Some(ctl.pane_gen()) {
        preview::model_details(&cx, preview_size.width)
            .map(|v| v.offset(origin.x, origin.y + preview_size.height + 22.0))
    } else {
        None
    };
    let scan = (step == Step::Folder && ctl.flow().folder.is_some() && !ctl.flow().scanning)
        .then(|| ctl.0.scan_gen.get());
    let key = ctl.0.key;
    ZStack::new(views![right, left, pv.allows_hit_testing(false), details])
        .alignment(Alignment::TOP_LEADING)
        .frame(FrameSpec::fixed(win.width, win.height).alignment(Alignment::TOP_LEADING))
        .background(p.bg)
        .on_change(scan, move || {
            // After a folder scan, shape the upcoming text while the user
            // reviews the selection. Never mount a second form or advance
            // state. Skip stale work if the selection changes or we leave.
            let Some(scan) = scan else { return };
            run_on_main(move || with_ctl(key, |ctl| {
                if ctl.0.scan_gen.get() != scan || ctl.flow().step != Step::Folder { return; }
                let cx = Cx { ctl: ctl.clone(), p: palette(), lang: ctl.flow().lang };
                let env = Env::new(if cx.p.is_dark { ColorScheme::Dark } else { ColorScheme::Light });
                let pv = preview::preview(&cx, preview_size, Step::Ai, false);
                kit_ui::layout::measure_view(&pv, &env, kit_ui::geometry::Proposal::size(preview_size));
                steps::measure_ai(&cx, &env, lw - if win.height <= 680.0 { 58.0 } else { 88.0 });
            }));
        })
}

fn left_panel(cx: &Cx, lw: f64, h: f64, entered: bool) -> View {
    let p = cx.p;
    let motion = cx.ctl.motion();
    let fade = |v: View, delay: f64| -> View {
        if motion { v.opacity(if entered { 1.0 } else { 0.6 }).animation(Animation::ease_out(0.22).delay(delay), entered) } else { v }
    };
    // Keep the privacy note above the fade and the pinned navigation even
    // when the form must fit four local models at 920×620.
    let compact = h <= 680.0;
    let inset = if compact { 29.0 } else { 44.0 };
    let rail = fade(step_rail(cx).padding_edges(Edges::TOP, if compact { 42.0 } else { 54.0 }).padding_edges(Edges::HORIZONTAL, inset), 0.0);
    let nav = fade(nav_row(cx).padding_edges(Edges::TOP, if compact { 10.0 } else { 16.0 })
        .padding_edges(Edges::HORIZONTAL, inset).padding_edges(Edges::BOTTOM, if compact { 18.0 } else { 28.0 }), 0.06);
    let stage = stage(cx, inset, compact);
    VStack::new(views![rail, stage, nav])
        .spacing(0.0)
        .frame(FrameSpec::fixed(lw, h))
        .background(p.bg)
        .overlay_aligned(Rectangle::new().fill(p.bd).width(1.0), Alignment::TRAILING)
}

/// Labeled step rail (`.rail`): numbered dots — done = accent-soft ✓, current = accent with the number.
fn step_rail(cx: &Cx) -> View {
    let p = cx.p;
    let cur = cx.ctl.flow().step;
    let labels = [Key::ObRailLanguage, Key::ObRailFolder, Key::ObRailAi, Key::ObRailVoice, Key::ObRailReady];
    let mut items: Vec<View> = Vec::with_capacity(9);
    for (i, s) in Step::ALL.iter().enumerate() {
        if i > 0 {
            items.push(Rectangle::new().fill(p.bd).height(1.0).frame(FrameSpec::new().min_width(6.0).max_width(f64::INFINITY)));
        }
        let (done, current) = (*s < cur, *s == cur);
        let dot = ZStack::new(views![
            Circle::new().fill(if done { p.acs } else if current { p.ac } else { Color::CLEAR })
                .animation(cx.ctl.motion().then(|| Animation::ease_out(0.17)), (done, current)),
            Circle::new().stroke_border(if done || current { Color::CLEAR } else { p.bd2 }, 1.5),
            if done {
                icon(Icon::Check, 10.0, p.ac)
            } else {
                Text::new(format!("{}", i + 1))
                    .font(sage_font(10.0, FontWeight::Semibold))
                    .foreground(if current { p.on_accent } else { p.tx3 })
                    .into_view()
            },
        ])
        .frame(FrameSpec::fixed(18.0, 18.0));
        items.push(
            HStack::new(views![
                dot,
                Text::new(cx.t(labels[i]))
                    .font(sage_font(12.0, FontWeight::Medium))
                    .foreground(if current { p.tx } else { p.tx3 })
                    .line_limit(Some(1))
                    .fixed_size(),
            ])
            .spacing(7.0)
            .into_view(),
        );
    }
    HStack::new(items).spacing(8.0).into_view()
}

fn nav_row(cx: &Cx) -> View {
    let p = cx.p;
    let nav = cx.ctl.flow().nav();
    let back = nav.back.then(|| {
        let c = cx.ctl.clone();
        art::button(&p, cx.t(Key::CommonBack), false, false, BtnSize::Regular, None, true, 1.0, Rc::new(move || c.back()))
    });
    let title = match nav.title {
        NavTitle::Continue => cx.t(Key::ObContinueAction),
        NavTitle::DownloadContinue => cx.t(Key::ObDownloadContinue),
        NavTitle::OpenSage => cx.t(Key::ObOpenSage),
    };
    let c = cx.ctl.clone();
    let primary = art::button(&p, title, true, nav.arrow, BtnSize::Regular, Some(170.0), nav.can_next, 1.0, Rc::new(move || c.next()))
        .keyboard_shortcut_default();
    let row = HStack::new(views![back, Spacer::new(), primary]).spacing(10.0);
    if nav.show { row.into_view() } else { row.opacity(0.0).allows_hit_testing(false) }
}

/// Give the current form the whole viewport. Only the form scrolls on
/// compact windows. The step rail and navigation remain pinned.
fn stage(cx: &Cx, inset: f64, compact: bool) -> View {
    let cx = cx.clone();
    GeometryReader::new(move |geo: &GeometryProxy| {
        let h = geo.size().height;
        let step = cx.ctl.flow().step;
        // Switching local/cloud must never move the selector out from
        // under the mouse. Reserve the local list's space for every engine.
        let pad = if compact { 16.0 } else { 24.0 };
        let room = (h - 2.0 * pad).max(0.0);
        let mut form = steps::pane(&cx, step);
        if step == Step::Ai {
            form = form.frame(FrameSpec::new().min_height(room.min(464.0)).alignment(Alignment::TOP_LEADING));
        }
        let content = form
            .padding_edges(Edges::VERTICAL, pad)
            .padding_edges(Edges::HORIZONTAL, inset)
            .frame(FrameSpec::new().min_height(h).max_width(f64::INFINITY));
        let fade_top = (14.0 / h.max(1.0)).min(0.2);
        let fade_bottom = 1.0 - ((if compact { 14.0 } else { 22.0 }) / h.max(1.0)).min(0.2);
        ScrollView::vertical(content).shows_indicators(false).mask(LinearGradient::new(
            Gradient::stops(vec![(Color::CLEAR, 0.0), (Color::BLACK, fade_top), (Color::BLACK, fade_bottom), (Color::CLEAR, 1.0)]),
            UnitPoint::TOP,
            UnitPoint::BOTTOM,
        ))
    })
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
}
