//! Onboarding state machine (no AppKit, no services): steps language → folder → AI → voice → setup
//! (downloads, then «Всё готово!»), what the pinned nav shows, the download plan and its honest byte
//! accounting (mockup `onboarding.js` `downloads()/dlState()/navState()`; 1.1.0
//! `OnboardingViewModel.swift` `canAdvance/next/back/startDownloads`). The controller in `mod.rs` feeds
//! service states in and turns intents into service calls.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use kit_cloud::{CloudProvider, CloudRegion};
use sage_ai::engine::AiEngine;
use sage_ai::models::ModelState;
use sage_core::localization::AppLanguage;
use sage_speech::RowState;

use super::folder::FolderInfo;

/// The five steps of the labeled rail (Язык → Папка → ИИ → Голос → Готово).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Step {
    Language,
    Folder,
    Ai,
    Voice,
    Setup,
}

impl Step {
    pub const ALL: [Step; 5] = [Step::Language, Step::Folder, Step::Ai, Step::Voice, Step::Setup];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn next(self) -> Step {
        Step::ALL[(self.index() + 1).min(4)]
    }

    pub fn prev(self) -> Step {
        Step::ALL[self.index().saturating_sub(1)]
    }
}

/// Why a key was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum KeyProblem {
    /// 401/403: «Ключ не подошёл — проверьте его».
    Rejected,
    /// Network/transport: «Нет связи с {name} — попробуйте позже».
    Offline,
    /// Anything else (5xx, decode): «{name}: ошибка сервиса».
    Service,
}

impl KeyProblem {
    pub fn of(e: &kit_cloud::ClientError) -> KeyProblem {
        use kit_cloud::ClientError as E;
        match e {
            e if e.is_auth() => KeyProblem::Rejected,
            E::Transport(_) | E::Cancelled => KeyProblem::Offline,
            _ => KeyProblem::Service,
        }
    }
}

/// State of the key field of one provider.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum KeyCheck {
    /// Nothing verified yet (the field may hold text).
    Unverified,
    Checking,
    /// Verified and stored (now, or already before onboarding).
    Active,
    Invalid(KeyProblem),
}

/// One cloud provider on the AI step.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CloudPick {
    pub provider: CloudProvider,
    /// Text of the key field (never logged).
    pub input: String,
    pub check: KeyCheck,
    /// Models listed with the key (`GET /models`).
    pub models: Vec<String>,
    /// The user's pick; `None` = the provider default (fast model).
    pub model: Option<String>,
    pub region: CloudRegion,
}

impl CloudPick {
    pub fn new(provider: CloudProvider) -> CloudPick {
        CloudPick { provider, input: String::new(), check: KeyCheck::Unverified, models: Vec::new(), model: None, region: CloudRegion::Global }
    }

    /// The model the provider will answer with: the pick, else the fast default of the list.
    pub fn effective_model(&self) -> Option<String> {
        self.model.clone().or_else(|| kit_cloud::pick_model(&self.models, None, true))
    }
}

/// Voice-input choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Voice {
    Model(&'static str),
    Off,
}

/// What one planned download is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DlKind {
    /// Local answer model (catalog id).
    Llm(&'static str),
    /// Speech model (catalog id).
    Asr(&'static str),
}

/// A planned download (sequential like 1.1.0: answer model, then speech).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DlItem {
    pub kind: DlKind,
    pub name: &'static str,
    /// Exact (LLM manifest) or estimated (speech catalog) size; replaced by the service's total
    /// once the transfer reports one.
    pub size: u64,
    /// Most bytes this item has reported so far: a service that verifies a finished file and then
    /// transfers the next one never moves the bar back.
    pub reached: u64,
}

/// Where one planned item is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ItemState {
    Queued,
    Active { done: u64, total: u64 },
    Verifying,
    Done,
    Failed(String),
}

impl ItemState {
    pub fn of_model(s: &ModelState) -> ItemState {
        match s {
            ModelState::NotInstalled => ItemState::Queued,
            ModelState::Downloading { done, total } => ItemState::Active { done: *done, total: *total },
            ModelState::Verifying => ItemState::Verifying,
            ModelState::Installed => ItemState::Done,
            ModelState::Failed(m) => ItemState::Failed(m.clone()),
        }
    }

    pub fn of_speech(s: &RowState, lang: AppLanguage) -> ItemState {
        match s {
            RowState::Absent => ItemState::Queued,
            RowState::Downloading { done, total } => ItemState::Active { done: *done, total: *total },
            RowState::Ready => ItemState::Done,
            RowState::Failed(e) => ItemState::Failed(sage_speech::failure_text(e, lang)),
        }
    }
}

/// Bytes/second over the last few seconds of progress samples.
#[derive(Clone, Debug, Default)]
pub struct SpeedMeter {
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedMeter {
    const WINDOW: Duration = Duration::from_secs(3);

    pub fn sample(&mut self, at: Instant, done: u64) {
        if self.samples.back().is_some_and(|(_, d)| *d > done) {
            self.samples.clear(); // a retry restarted the accounting
        }
        self.samples.push_back((at, done));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| at.duration_since(*t) > Self::WINDOW) {
            self.samples.pop_front();
        }
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }

    /// `None` until two samples ≥ 0.3 s apart exist.
    pub fn bytes_per_sec(&self) -> Option<f64> {
        let (t0, d0) = *self.samples.front()?;
        let (t1, d1) = *self.samples.back()?;
        let dt = t1.duration_since(t0).as_secs_f64();
        (dt >= 0.3 && d1 > d0).then(|| (d1 - d0) as f64 / dt)
    }
}

/// One row of the download card.
#[derive(Clone, Debug, PartialEq)]
pub struct DlRow {
    pub item: DlItem,
    pub state: ItemState,
    /// Bytes counted for this item (finished = size).
    pub done: u64,
    pub total: u64,
}

/// The whole download step (mockup `dlState()`, with real bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct DlSummary {
    pub rows: Vec<DlRow>,
    pub done: u64,
    pub total: u64,
    /// `done / total` (1 when nothing to download).
    pub fraction: f64,
    pub verifying: bool,
    /// The first failure (row text).
    pub failed: Option<String>,
    pub complete: bool,
    pub speed: Option<f64>,
    /// Seconds left at the current speed.
    pub eta: Option<u64>,
}

/// Pinned nav row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nav {
    pub show: bool,
    pub back: bool,
    pub can_next: bool,
    pub title: NavTitle,
    /// Trailing arrow on «Продолжить» (steps 1–3).
    pub arrow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavTitle {
    Continue,
    DownloadContinue,
    OpenSage,
}

/// Everything the onboarding has chosen so far.
#[derive(Clone, Debug)]
pub struct Flow {
    pub step: Step,
    /// +1 forward, −1 back (direction of the last step transition).
    pub dir: i8,
    pub lang: AppLanguage,
    pub folder: Option<FolderInfo>,
    /// A picked folder is being scanned.
    pub scanning: bool,
    pub engine: AiEngine,
    pub llm: &'static str,
    pub deepseek: CloudPick,
    pub glm: CloudPick,
    pub voice: Voice,
    /// Fixed when the setup step starts.
    pub plan: Vec<DlItem>,
    pub states: Vec<ItemState>,
    pub speed: SpeedMeter,
}

impl Flow {
    pub fn new(lang: AppLanguage, llm: &'static str, voice: Voice) -> Flow {
        Flow {
            step: Step::Language,
            dir: 1,
            lang,
            folder: None,
            scanning: false,
            engine: AiEngine::Local,
            llm,
            deepseek: CloudPick::new(CloudProvider::DeepSeek),
            glm: CloudPick::new(CloudProvider::Glm),
            voice,
            plan: Vec::new(),
            states: Vec::new(),
            speed: SpeedMeter::default(),
        }
    }

    pub fn cloud(&self, p: CloudProvider) -> &CloudPick {
        match p {
            CloudProvider::DeepSeek => &self.deepseek,
            CloudProvider::Glm => &self.glm,
        }
    }

    pub fn cloud_mut(&mut self, p: CloudProvider) -> &mut CloudPick {
        match p {
            CloudProvider::DeepSeek => &mut self.deepseek,
            CloudProvider::Glm => &mut self.glm,
        }
    }

    /// «Продолжить» allowed: folder chosen on step 2; a cloud engine needs an active key on step 3.
    pub fn can_advance(&self) -> bool {
        match self.step {
            Step::Folder => self.folder.is_some(),
            Step::Ai => match self.engine.cloud() {
                None => true,
                Some(p) => self.cloud(p).check == KeyCheck::Active,
            },
            Step::Setup => self.is_ready(),
            _ => true,
        }
    }

    /// The download plan for the current choices: the local model unless installed / a cloud engine,
    /// then the speech model unless installed / off / unavailable on this Mac.
    pub fn plan_for(&self, llm_installed: bool, llm_name: &'static str, llm_size: u64, asr: Option<(&'static str, u64, bool)>) -> Vec<DlItem> {
        let mut out = Vec::new();
        if self.engine == AiEngine::Local && !llm_installed {
            out.push(DlItem { kind: DlKind::Llm(self.llm), name: llm_name, size: llm_size, reached: 0 });
        }
        if let (Voice::Model(id), Some((name, size, ready))) = (self.voice, asr)
            && !ready
        {
            out.push(DlItem { kind: DlKind::Asr(id), name, size, reached: 0 });
        }
        out
    }

    pub fn nav(&self) -> Nav {
        let s = self.step;
        let title = match s {
            Step::Voice if self.has_downloads() => NavTitle::DownloadContinue,
            Step::Setup => NavTitle::OpenSage,
            _ => NavTitle::Continue,
        };
        Nav {
            show: s != Step::Setup || self.is_ready(),
            back: matches!(s, Step::Folder | Step::Ai | Step::Voice),
            can_next: self.can_advance(),
            title,
            arrow: s < Step::Voice,
        }
    }

    /// Whether the voice step's button downloads (computed from the plan the controller previewed).
    pub fn has_downloads(&self) -> bool {
        !self.plan.is_empty()
    }

    /// Setup step with nothing left to do.
    pub fn is_ready(&self) -> bool {
        self.step == Step::Setup && self.states.iter().all(|s| *s == ItemState::Done)
    }

    /// Index of the item to (re)start: the first that is neither done nor running.
    pub fn next_to_start(&self) -> Option<usize> {
        let first_open = self.states.iter().position(|s| *s != ItemState::Done)?;
        matches!(self.states[first_open], ItemState::Queued | ItemState::Failed(_)).then_some(first_open)
    }

    /// Records service states (index-aligned with `plan`) and a speed sample. A transfer's real total
    /// replaces the catalog estimate for good (speech sizes are estimates).
    pub fn set_states(&mut self, states: Vec<ItemState>, now: Instant) {
        for (it, st) in self.plan.iter_mut().zip(&states) {
            match st {
                ItemState::Active { done, total } => {
                    if *total > 0 {
                        it.size = *total;
                    }
                    it.reached = it.reached.max(*done);
                }
                ItemState::Done => it.reached = it.size,
                _ => {}
            }
        }
        self.states = states;
        let s = self.summary_bytes();
        self.speed.sample(now, s.0);
    }

    fn summary_bytes(&self) -> (u64, u64) {
        let mut done = 0;
        let mut total = 0;
        for (it, st) in self.plan.iter().zip(&self.states) {
            let (d, t) = row_bytes(it, st);
            done += d;
            total += t;
        }
        (done, total)
    }

    /// Honest accounting over the real bytes of every planned item.
    pub fn summary(&self) -> DlSummary {
        let rows: Vec<DlRow> = self
            .plan
            .iter()
            .zip(self.states.iter().chain(std::iter::repeat(&ItemState::Queued)))
            .map(|(it, st)| {
                let (done, total) = row_bytes(it, st);
                DlRow { item: it.clone(), state: st.clone(), done, total }
            })
            .collect();
        let (done, total) = (rows.iter().map(|r| r.done).sum::<u64>(), rows.iter().map(|r| r.total).sum::<u64>());
        let failed = rows.iter().find_map(|r| match &r.state {
            ItemState::Failed(m) => Some(m.clone()),
            _ => None,
        });
        let verifying = rows.iter().any(|r| r.state == ItemState::Verifying);
        let complete = rows.iter().all(|r| r.state == ItemState::Done);
        let speed = self.speed.bytes_per_sec();
        let eta = speed.filter(|s| *s > 0.0).map(|s| ((total.saturating_sub(done)) as f64 / s).ceil() as u64);
        DlSummary {
            fraction: if total == 0 { 1.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) },
            rows,
            done,
            total,
            verifying,
            failed,
            complete,
            speed,
            eta,
        }
    }
}

/// (done, total) bytes of one row: a running transfer counts its in-flight bytes (never below what it
/// already reached), a verifying one what it reached, a finished one its full size, a queued or failed
/// one nothing (the error is shown).
fn row_bytes(it: &DlItem, st: &ItemState) -> (u64, u64) {
    match st {
        ItemState::Active { done, total } => {
            let total = if *total > 0 { *total } else { it.size };
            ((*done).max(it.reached).min(total), total)
        }
        ItemState::Verifying => (it.reached.min(it.size), it.size),
        ItemState::Done => (it.size, it.size),
        ItemState::Queued | ItemState::Failed(_) => (0, it.size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow() -> Flow {
        Flow::new(AppLanguage::Ru, "qwen3.5-4b", Voice::Model("tinyasr-en-ru-uk"))
    }

    #[test]
    fn nav_follows_the_mockup() {
        let mut f = flow();
        assert_eq!(f.nav(), Nav { show: true, back: false, can_next: true, title: NavTitle::Continue, arrow: true });
        f.step = Step::Folder;
        assert!(!f.nav().can_next, "folder required");
        assert!(f.nav().back);
        f.step = Step::Ai;
        f.engine = AiEngine::DeepSeek;
        assert!(!f.nav().can_next, "cloud needs an active key");
        f.deepseek.check = KeyCheck::Checking;
        assert!(!f.nav().can_next);
        f.deepseek.check = KeyCheck::Active;
        assert!(f.nav().can_next);
        f.engine = AiEngine::Local;
        assert!(f.nav().can_next);
        f.step = Step::Voice;
        f.plan = f.plan_for(false, "Qwen3.5 4B", 3_060_000_000, Some(("TinyASR", 37_000_000, false)));
        assert_eq!(f.nav().title, NavTitle::DownloadContinue);
        assert!(!f.nav().arrow);
        f.step = Step::Setup;
        f.states = vec![ItemState::Queued, ItemState::Queued];
        assert!(!f.nav().show, "nav hidden while downloading");
        f.states = vec![ItemState::Done, ItemState::Done];
        assert_eq!(f.nav(), Nav { show: true, back: false, can_next: true, title: NavTitle::OpenSage, arrow: false });
    }

    #[test]
    fn plan_skips_installed_cloud_and_off() {
        let mut f = flow();
        assert_eq!(f.plan_for(false, "Q", 10, Some(("T", 5, false))).len(), 2);
        assert_eq!(f.plan_for(true, "Q", 10, Some(("T", 5, false))).len(), 1, "installed LLM skipped");
        assert_eq!(f.plan_for(false, "Q", 10, Some(("T", 5, true))).len(), 1, "ready speech skipped");
        f.engine = AiEngine::Glm;
        f.voice = Voice::Off;
        assert!(f.plan_for(false, "Q", 10, None).is_empty(), "cloud + no voice → straight to «Всё готово!»");
    }

    #[test]
    fn accounting_is_honest_and_sequential() {
        let mut f = flow();
        f.step = Step::Setup;
        f.plan = f.plan_for(false, "Qwen3.5 4B", 3_060_000_000, Some(("TinyASR", 37_000_000, false)));
        let t0 = Instant::now();
        f.set_states(vec![ItemState::Queued, ItemState::Queued], t0);
        assert_eq!(f.next_to_start(), Some(0));
        f.set_states(vec![ItemState::Active { done: 1_420_000_000, total: 3_060_000_000 }, ItemState::Queued], t0 + Duration::from_secs(1));
        assert_eq!(f.next_to_start(), None, "never two transfers at once");
        let s = f.summary();
        assert_eq!((s.done, s.total), (1_420_000_000, 3_097_000_000));
        assert!((s.fraction - 1_420_000_000.0 / 3_097_000_000.0).abs() < 1e-9);
        assert_eq!(s.speed.map(|v| v.round()), Some(1_420_000_000.0));
        f.set_states(vec![ItemState::Verifying, ItemState::Queued], t0 + Duration::from_secs(2));
        assert!(f.summary().verifying);
        f.set_states(vec![ItemState::Done, ItemState::Active { done: 10_000_000, total: 36_500_000 }], t0 + Duration::from_secs(3));
        let s = f.summary();
        assert_eq!(s.total, 3_060_000_000 + 36_500_000, "the service's real total replaces the estimate");
        f.set_states(vec![ItemState::Done, ItemState::Failed("x".into())], t0 + Duration::from_secs(4));
        assert_eq!(f.summary().failed.as_deref(), Some("x"));
        assert_eq!(f.next_to_start(), Some(1), "retry restarts the failed item");
        f.set_states(vec![ItemState::Done, ItemState::Done], t0 + Duration::from_secs(5));
        assert!(f.summary().complete && f.is_ready());
        assert_eq!(f.summary().fraction, 1.0);
    }

    #[test]
    fn key_problems_are_classified() {
        use kit_cloud::ClientError as E;
        assert_eq!(KeyProblem::of(&E::Http(401, String::new())), KeyProblem::Rejected);
        assert_eq!(KeyProblem::of(&E::Transport("offline".into())), KeyProblem::Offline);
        assert_eq!(KeyProblem::of(&E::Http(500, String::new())), KeyProblem::Service);
    }
}
