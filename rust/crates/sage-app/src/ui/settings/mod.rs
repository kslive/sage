//! Settings — the Sage 2.0 redesign (W17), concept B «Вкладки сверху» (owner-approved mockup
//! `docs/rust-port/mockups/settings/concept-b.html`, PNGs `png/b/*`): a tab strip with icons on top of
//! the main column (Основные · ИИ · Речь · Оформление · Git · Обновления · О программе) and one
//! centred column of cards. Replaces 1.1.0 `SettingsView.swift` (left nav + plain rows); behaviour of
//! every row ports `SettingsView.swift` / `SettingsViewModel.swift` (cited per tab module).
//!
//! * The tab is the router's `State<SettingsTab>` (SageShell); each tab's content has its own branch
//!   identity (`switch tab` in SwiftUI), so a switch removes the old cards and inserts the new ones —
//!   no morphing between tabs; no animation (1.1.0 had none).
//! * Every side effect goes through a service handle or [`SettingsHost`] (the shell's adapter over
//!   `AppModel`); interaction tests use temp suites, temp repos and mock servers through the same seams.
//! * The ИИ tab hosts SageEngines' `EngineSettingsSection` cards ([`SettingsDeps::ai_cards`]) in this
//!   module's card chrome ([`chrome`]).

pub mod chrome;
pub mod glyphs;
pub mod worker;

mod about;
mod appearance;
mod general;
mod git;
mod speech;
mod updates;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use kit_ui::prelude::*;
use sage_core::git::GitSyncOutcome;
use sage_core::localization::{self, AppLanguage, Key};
use sage_design::prelude::*;
use sage_speech::SpeechService;
use sage_vault::Vault;

pub use crate::model::SettingsTab;
use chrome::{CardItem, ChromeExt, card, ui_font};
use glyphs::{glyph, tab_glyph};

/// What Settings asks of the app shell (implemented by SageShell over `AppModel`; tests implement
/// it over temp vaults/repos). Main thread only.
pub trait SettingsHost {
    /// «Изменить» (folder): `NSOpenPanel` + vault switch (`RootView.changeVault`).
    fn change_vault(&self);
    /// The open vault (`None` = none); Settings uses its `GitService`.
    fn vault(&self) -> Option<Vault>;
    /// A git sync through the shell's save guard (flush editor → pause saves → sync on a worker →
    /// tree reload → resume → toast). `done` runs on the main thread. Ignored while one is running.
    fn git_sync(&self, done: Box<dyn FnOnce(&GitSyncOutcome)>);
    /// A git sync is running (auto-sync or «Синхронизировать сейчас»).
    fn git_sync_in_flight(&self) -> bool;
    /// Save guard around «Подключить репозиторий» (`.sageFlushAll` + `.sageGitSyncBegan` …).
    fn git_guard_begin(&self);
    /// … `.sageGitSynced`: resume editor saves, reload the tree, re-read `origin` into `sage.git.remote`.
    fn git_guard_end(&self);
    /// Toast (`onToast(icon, text, isError)`).
    fn toast(&self, icon: &str, text: &str, is_error: bool);
    /// The OTA updater (`None` = updater off: dev flavor without `SAGE_UPDATE_FEED`).
    fn updater(&self) -> Option<kit_updater::UpdaterService>;
    /// Replay the built-in 2.0 tour, including when OTA is disabled.
    fn replay_whats_new(&self);
}

/// The login item (`SMAppService.mainApp`): the system is the source of truth. Calls are XPC — run
/// off the main thread. Tests use a fake (never a real registration).
pub trait LoginItem: Send + Sync {
    fn is_enabled(&self) -> bool;
    /// Registers/unregisters and returns the ACTUAL state afterwards.
    fn set_enabled(&self, on: bool) -> bool;
}

/// `kit_platform::login_item` (production).
pub struct SystemLoginItem;

impl LoginItem for SystemLoginItem {
    fn is_enabled(&self) -> bool {
        kit_platform::login_item::is_enabled()
    }
    fn set_enabled(&self, on: bool) -> bool {
        kit_platform::login_item::set_enabled(on)
    }
}

/// Everything Settings reads or does outside its own view state.
#[derive(Clone)]
pub struct SettingsDeps {
    pub host: Rc<dyn SettingsHost>,
    pub login_item: Arc<dyn LoginItem>,
    /// Speech service (`None`: the Речь tab shows nothing).
    pub speech: Option<SpeechService>,
    /// SageEngines' `EngineSettingsSection` cards (engines · models on this Mac · cloud), each a
    /// list of card children wrapped here in [`chrome::card`]. `None`: the ИИ tab is empty.
    pub ai_cards: Option<Rc<dyn Fn() -> Vec<Vec<CardItem>>>>,
}

/// A downloaded speech model queued for deletion (confirm dialog, `SettingsView.swift:60-70`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingDelete {
    pub id: &'static str,
    pub name: &'static str,
}

/// Per-view `@State` of the Settings screen (lives while Settings is shown).
#[derive(Clone)]
pub(crate) struct ViewState {
    /// `SMAppService` status; `None` until the first off-main read lands.
    pub launch: State<Option<bool>>,
    pub git: git::GitState,
    pub pending_delete: State<Option<PendingDelete>>,
}

/// Render context of one Settings pass.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub deps: SettingsDeps,
    pub vs: ViewState,
    pub tab: State<SettingsTab>,
    /// Interface language of this pass.
    pub lang: AppLanguage,
}

impl Ctx {
    pub fn t(&self, k: Key) -> &'static str {
        localization::tr(self.lang, k)
    }

    /// `Formatting.fileSize` in this pass's UI language: «3 ГБ» / «3 GB», «37 МБ» / «37 MB».
    pub fn size(&self, bytes: u64) -> String {
        sage_core::formatting::file_size(bytes.min(i64::MAX as u64) as i64, self.lang)
    }
}

/// `SettingsView(tab:)` — the Settings screen (installed by the shell as `Screens::settings`).
pub fn settings_view(deps: &SettingsDeps, tab: &State<SettingsTab>) -> View {
    prewarm();
    let deps = deps.clone();
    let tab = tab.clone();
    stateful(move |scope| {
        let vs = ViewState {
            launch: scope.state(|| None),
            git: git::GitState::new(scope),
            pending_delete: scope.state(|| None),
        };
        // Speech downloads/selection change on workers: re-render on the main thread (lives as long
        // as the Settings view).
        let speech = deps.speech.clone();
        scope.retained(move || {
            speech.map(|s| s.observe(Arc::new(|| kit_platform::main_thread::run_on_main(kit_ui::invalidate))))
        });
        let cx = Ctx { deps: deps.clone(), vs, tab: tab.clone(), lang: localization::language() };
        body(&cx)
    })
}

/// Content column: max 640 wide incl. padding (`.content`), 24/32/40 at typical sizes, 20/24/32 at
/// the minimum window (`.min .content`).
const CONTENT_MAX: f64 = 640.0;
/// Column width below which the compact paddings apply (the main column of a 920-pt window with
/// the default sidebar is 674 pt).
const COMPACT_BELOW: f64 = 760.0;

fn body(cx: &Ctx) -> View {
    let p = palette();
    let cx2 = cx.clone();
    let page = GeometryReader::new(move |geo: &GeometryProxy| {
        let compact = geo.size().width < COMPACT_BELOW;
        let (h, top, bottom) = if compact { (24.0, 20.0, 32.0) } else { (32.0, 24.0, 40.0) };
        ScrollView::vertical(
            content(&cx2)
                .padding_insets(EdgeInsets { top, leading: h, bottom, trailing: h })
                .frame(FrameSpec::new().max_width(CONTENT_MAX))
                .id("settings.column")
                .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::TOP)),
        )
        .shows_indicators(false)
        // The AI page has a large form below the local model list. Build the
        // next card as it approaches the viewport, including after a resize.
        .lazy_margin(64.0)
        .into_view()
    });
    let dialog = cx.vs.pending_delete.get().map(|pd| delete_dialog(cx, &pd));
    ZStack::new(views![
        VStack::new(views![tab_strip(cx), Rectangle::new().fill(p.bd).height(1.0), page])
            .alignment(HAlign::Center)
            .spacing(0.0),
        dialog,
    ])
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP))
    .background(p.bg)
}

/// Tab label: approved 1.1.0 titles where they fit the strip, short drafts for ИИ/Речь/Git.
pub(crate) fn tab_title(lang: AppLanguage, t: SettingsTab) -> &'static str {
    let k = match t {
        SettingsTab::General => Key::SettingsGeneral,
        SettingsTab::Ai => Key::SettingsTabAi,
        SettingsTab::Speech => Key::SettingsTabSpeech,
        SettingsTab::Appearance => Key::SettingsAppearance,
        SettingsTab::Git => Key::SettingsTabGit,
        SettingsTab::Updates => Key::SettingsUpdates,
        SettingsTab::About => Key::SettingsAbout,
    };
    localization::tr(lang, k)
}

/// `.tabs`: centred strip, gap 4, padding 10/16/9; `.tab`: icon 18 over an 11.5-pt label, min width
/// 74, padding 7/10/6, radius 9; the current tab on `acs` in the accent colour.
fn tab_strip(cx: &Ctx) -> View {
    let p = palette();
    let current = cx.tab.get();
    let items: Vec<View> = SettingsTab::ALL
        .iter()
        .map(|&t| {
            let on = t == current;
            let fg = if on { p.ac } else { p.tx2 };
            let state = cx.tab.clone();
            Button::new(
                move || {
                    if state.get() != t {
                        state.set(t);
                    }
                },
                VStack::new(views![
                    glyph(tab_glyph(t), 18.0, 1.35, fg),
                    Text::new(tab_title(cx.lang, t)).font(ui_font(11.5, FontWeight::Medium)).foreground(fg).fixed_size(),
                ])
                .alignment(HAlign::Center)
                .spacing(4.0)
                .padding_insets(EdgeInsets { top: 7.0, leading: 10.0, bottom: 6.0, trailing: 10.0 })
                .frame(FrameSpec::new().min_width(74.0))
                .background(RoundedRectangle::new(9.0).fill(if on { p.acs } else { Color::CLEAR }))
                .content_shape(RoundedRectangle::new(9.0)),
            )
            .button_style(ButtonStyle::Plain)
            .id(("settings.tab", t.raw()))
        })
        .collect();
    HStack::new(items)
        .spacing(4.0)
        .padding_insets(EdgeInsets { top: 10.0, leading: 16.0, bottom: 9.0, trailing: 16.0 })
        .frame(FrameSpec::new().max_width(f64::INFINITY))
}

/// `switch tab { … }`: each tab is its own branch, so its cards are removed/inserted as a whole. The
/// cards sit in a `LazyVStack` (SwiftUI `ScrollView { LazyVStack }`): a card below the visible window
/// (± 64 pt) is only estimated, so a long tab (ИИ) does not lay out, build layers for and
/// rasterize its bottom cards on the switch frame.
fn content(cx: &Ctx) -> View {
    let tab = cx.tab.get();
    let sections: Vec<View> = match tab {
        SettingsTab::General => general::general_tab(cx),
        SettingsTab::Ai => ai_tab(cx),
        SettingsTab::Speech => speech::speech_tab(cx),
        SettingsTab::Appearance => appearance::appearance_tab(cx),
        SettingsTab::Git => git::git_tab(cx),
        SettingsTab::Updates => updates::updates_tab(cx),
        SettingsTab::About => about::about_tab(cx),
    };
    LazyVStack::new(sections).alignment(HAlign::Leading).spacing(16.0).max_width_infinity_leading().branch(tab.raw())
}

/// ИИ: SageEngines' cards (engine tiles · models on this Mac · cloud keys) in Settings chrome.
fn ai_tab(cx: &Ctx) -> Vec<View> {
    match &cx.deps.ai_cards {
        Some(f) => f().into_iter().filter(|c| !c.is_empty()).map(card).collect(),
        None => Vec::new(),
    }
}

/// Delete-model confirmation (`alert(s.common.delete, …) { Delete (destructive, default) · Cancel }`,
/// message «name»), drawn in-window over a scrim.
fn delete_dialog(cx: &Ctx, pd: &PendingDelete) -> View {
    let p = palette();
    let pending = cx.vs.pending_delete.clone();
    let cancel = pending.clone();
    let (speech, id) = (cx.deps.speech.clone(), pd.id);
    let confirm = move || {
        pending.set(None);
        if let Some(s) = &speech {
            s.delete(id);
        }
    };
    let panel = VStack::new(views![
        Text::new(cx.t(Key::CommonDelete)).font(ui_font(14.0, FontWeight::Semibold)).foreground(p.tx).fixed_size(),
        Text::new(format!("«{}»", pd.name)).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx2).fixed_size(),
        HStack::new(views![
            Spacer::min_length(0.0),
            chrome::btn(cx.t(Key::CommonCancel), chrome::BtnKind::Ghost, None, move || cancel.set(None)).keyboard_shortcut_cancel(),
            chrome::btn(cx.t(Key::CommonDelete), chrome::BtnKind::Primary, None, confirm).keyboard_shortcut_default(),
        ])
        .spacing(8.0)
        .padding_edges(Edges::TOP, 8.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(6.0)
    .padding(20.0)
    .frame(FrameSpec::new().width(320.0))
    .background(RoundedRectangle::new(chrome::CARD_RADIUS).fill(p.bg2))
    .overlay(RoundedRectangle::new(chrome::CARD_RADIUS).stroke_border(p.bd, 1.0).allows_hit_testing(false))
    .sage_elevation(&p);
    let dismiss = cx.vs.pending_delete.clone();
    ZStack::new(views![Color::BLACK.opacity(0.35).on_tap(move || dismiss.set(None)), panel])
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
}

/// Once per process, when Settings is first built, a worker reads the macOS version (О программе)
/// and lays out the ru + en alphabet in every font Settings uses. Core Text's font and shaping caches
/// are process-wide, so a tab's first visit no longer pays first-use font loading/shaping on the main
/// thread (measured: Git first visit layout 3.5 → ~1 ms). kit-ui's own text-layout cache is per thread
/// and stays untouched.
fn prewarm() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // AppKit measures a plain field using a temporary NSTextField the first
    // time it sees a font. Cache both heights after the opening render, before
    // the first tab switch. No focus, window or secure input is involved.
    kit_platform::main_thread::run_on_main(chrome::prepare_field_metrics);
    std::thread::Builder::new()
        .name("sage-settings-prewarm".into())
        .spawn(|| {
            about::read_macos_version();
            const SAMPLE: &str = "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя \
                                  ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz 0123456789 .,:;·«»—–-+%/()•…";
            let mut fonts = vec![chrome::display_font(11.5), chrome::display_font(13.0), chrome::display_font(25.0)];
            for w in [FontWeight::Regular, FontWeight::Medium, FontWeight::Semibold] {
                fonts.extend([11.0, 11.5, 12.0, 12.5, 13.0, 13.5, 14.0, 15.0].map(|s| ui_font(s, w)));
            }
            fonts.extend([11.5, 12.0, 12.5].map(|s| Font::system_mono(s, FontWeight::Regular)));
            let env = Env::new_snapshot(ColorScheme::Dark);
            for font in fonts {
                let style = kit_ui::text::TextStyle { font, ..kit_ui::text::TextStyle::from_env(&env) };
                let span = kit_ui::text::TextSpan { text: SAMPLE.to_owned(), ..Default::default() };
                kit_ui::text::layout_text(&[span], &style, kit_ui::geometry::Proposal::UNSPECIFIED);
            }
        })
        .ok();
}

/// `~/…` form of a path (`(path as NSString).abbreviatingWithTildeInPath`).
pub(crate) fn abbreviate_home(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home {
        Some(h) if path.starts_with(&h) && h.as_os_str().len() > 1 => {
            let rest = path.strip_prefix(&h).unwrap_or(path);
            if rest.as_os_str().is_empty() { "~".to_owned() } else { format!("~/{}", rest.display()) }
        }
        _ => path.display().to_string(),
    }
}

/// Every Settings tab in strip order with its label (tests, visual diff).
pub fn tab_titles(lang: AppLanguage) -> Vec<(SettingsTab, &'static str)> {
    SettingsTab::ALL.iter().map(|&t| (t, tab_title(lang, t))).collect()
}
