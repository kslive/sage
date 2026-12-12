//! Git (`SettingsView.swift:391-499` + `SettingsViewModel.swift` «MARK: - Git»; mockup `git` /
//! `git-connect`): not connected → dashed «Подключите Git» card (remote URL + HTTPS token +
//! «Подключить репозиторий»); connected → repository card (remote, branch · last sync, Synced /
//! Syncing, «Синхронизировать сейчас», «Отключить»), auto-sync + frequency, recent commits.
//!
//! Git runs on workers ([`spawn_then`]); syncs go through the shell's save guard
//! ([`super::SettingsHost::git_sync`]); connect is wrapped in the same guard.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use kit_ui::prelude::*;
use sage_core::git::{GitCommit, GitRepoInfo, GitSyncFrequency};
use sage_core::localization::Key;
use sage_core::settings::Settings;
use sage_design::prelude::*;
use sage_vault::GitError;

use super::Ctx;
use super::chrome::{
    BODY_LH, BtnKind, CardItem, ChromeExt, btn, card, card_head, css_lh, css_lh_font, dashed_card, field, field_stand_in, pad, pill, row,
    spinner, stack_row, ui_font,
};
use super::glyphs::Glyph;
use super::worker::spawn_then;

/// Git part of the view state (`SettingsViewModel` git fields).
#[derive(Clone)]
pub(crate) struct GitState {
    pub info: State<Option<GitRepoInfo>>,
    pub commits: State<Vec<GitCommit>>,
    /// Vault root the info was loaded for (reload on a vault switch).
    pub loaded_for: State<Option<PathBuf>>,
    pub remote_input: State<String>,
    pub token_input: State<String>,
    /// «Подключить репозиторий» in flight.
    pub connecting: State<bool>,
    /// The heavy parts are mounted ([`go_live`]).
    pub live: State<bool>,
    live_timer: Rc<RefCell<Option<Timer>>>,
}

impl GitState {
    pub fn new(scope: &mut Scope) -> GitState {
        GitState {
            info: scope.state(|| None),
            commits: scope.state(Vec::new),
            loaded_for: scope.state(|| None),
            remote_input: scope.state(String::new),
            token_input: scope.state(String::new),
            connecting: scope.state(|| false),
            live: scope.state(|| false),
            live_timer: scope.retained(|| RefCell::new(None)),
        }
    }
}

/// `isGitConnected`: a remote (not just a local repository) — after «Отключить» the `.git` stays.
pub(crate) fn is_connected(info: Option<&GitRepoInfo>) -> bool {
    if let Some(i) = info
        && !i.remote_url.is_empty()
        && i.remote_url != "—"
    {
        return true;
    }
    Settings.git_remote().is_some()
}

/// `loadGit()`: repository info + the last 5 commits on a worker.
pub(crate) fn load(cx: &Ctx) {
    let Some(vault) = cx.deps.host.vault() else {
        cx.vs.git.info.set_if_changed(None);
        cx.vs.git.commits.set_if_changed(Vec::new());
        cx.vs.git.loaded_for.set_if_changed(None);
        return;
    };
    let gs = cx.vs.git.clone();
    let root = vault.root().to_path_buf();
    spawn_then(
        "sage-settings-git",
        move || (vault.git().info(), vault.git().recent_commits(5)),
        move |(info, commits)| {
            gs.info.set(info);
            gs.commits.set(commits);
            gs.loaded_for.set(Some(root));
        },
    );
}

pub(crate) fn git_tab(cx: &Ctx) -> Vec<View> {
    let root = cx.deps.host.vault().map(|v| v.root().to_path_buf());
    let reload = cx.clone();
    let key = root.clone();
    let live = cx.vs.git.live.get();
    let views = if is_connected(cx.vs.git.info.get().as_ref()) { connected(cx, live) } else { vec![connect_form(cx, live)] };
    let gs = cx.vs.git.clone();
    // `.task { await vm.loadGit() }` — on appear and when the vault changes.
    views
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            if i == 0 {
                let (r, gs) = (reload.clone(), gs.clone());
                v.task(&key, move || load(&r)).on_appear(move || go_live(&gs))
            } else {
                v
            }
        })
        .collect()
}

/// Mounts the tab's heavy parts (the secure field of the connect form — the process's first
/// `NSSecureTextField` alone costs ~3.5 ms of main thread — and the recent commits) one frame after
/// the tab's first frame: a 0-s timer fires after the run loop's Core Animation commit, so the first
/// visit shows the tab within budget and the rest lands on the next frame. Once per Settings view.
fn go_live(gs: &GitState) {
    if gs.live_timer.borrow().is_some() {
        return;
    }
    let live = gs.live.clone();
    *gs.live_timer.borrow_mut() = Some(Timer::once(0.0, move || live.set(true)));
}

fn connect_form(cx: &Ctx, live: bool) -> View {
    let p = palette();
    let gs = cx.vs.git.clone();
    let connect = cx.clone();
    let inner = VStack::new(views![
        github_tile(),
        css_lh(
            Text::new(cx.t(Key::SettingsGitConnectTitle)).font(ui_font(15.0, FontWeight::Semibold)).foreground(p.tx).fixed_size(),
            15.0,
            FontWeight::Semibold,
            BODY_LH,
        )
        .padding_edges(Edges::TOP, 2.0),
        css_lh(
            Text::new(cx.t(Key::SettingsGitConnectSub))
                .font(ui_font(12.0, FontWeight::Regular))
                .foreground(p.tx3)
                .multiline_text_alignment(TextAlignment::Center)
                .fixed_size_axes(false, true),
            12.0,
            FontWeight::Regular,
            BODY_LH,
        )
        .frame(FrameSpec::new().max_width(420.0))
        .padding_insets(EdgeInsets { top: -6.0, leading: 0.0, bottom: 4.0, trailing: 0.0 }),
        // Make the first field usable on the first frame and avoid creating both AppKit
        // controls on the frame that initializes the secure field.
        field(gs.remote_input.binding(), "https://github.com/user/notes.git", false, true, false),
        if live { field(gs.token_input.binding(), cx.t(Key::SettingsGitTokenHint), true, false, false) } else { field_stand_in(cx.t(Key::SettingsGitTokenHint), false) },
        if gs.connecting.get() {
            HStack::new(views![spinner(14.0), Text::new(cx.t(Key::SettingsSyncing)).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size()])
                .spacing(6.0)
                .height(28.0)
                .into_view()
        } else {
            btn(cx.t(Key::SettingsGitConnect), BtnKind::Primary, None, move || connect_git(&connect))
        },
    ])
    .alignment(HAlign::Center)
    .spacing(10.0)
    .padding_insets(EdgeInsets { top: 10.0, leading: 6.0, bottom: 6.0, trailing: 6.0 })
    .frame(FrameSpec::new().max_width(f64::INFINITY));
    dashed_card(vec![CardItem::row(pad(inner))])
}

/// `connectGit()`: stores the per-vault token, connects through the save guard, reloads, toasts.
fn connect_git(cx: &Ctx) {
    let gs = cx.vs.git.clone();
    let remote = gs.remote_input.get().trim().to_owned();
    let Some(vault) = cx.deps.host.vault() else { return };
    if remote.is_empty() || gs.connecting.get() {
        return;
    }
    let token = gs.token_input.get();
    gs.connecting.set(true);
    cx.deps.host.git_guard_begin();
    let merge = sage_core::formatting::git_commit_message(cx.t(Key::GitCommitMerge), SystemTime::now(), None);
    let account = sage_core::secrets::git_token_account(&vault.root().to_string_lossy());
    let conflict = cx.t(Key::GitConnectConflict);
    let (cx2, r2) = (cx.clone(), remote.clone());
    spawn_then(
        "sage-settings-git-connect",
        move || {
            if token.is_empty() {
                sage_core::secrets::delete(&account);
            } else {
                sage_core::secrets::set(&token, &account);
            }
            match vault.git().connect(&remote, &merge) {
                Ok(()) => None,
                Err(GitError::ConnectConflict(file)) => Some(format!("{conflict}: {file}")),
                Err(e) => Some(e.to_string()),
            }
        },
        move |error: Option<String>| {
            Settings.set_git_remote(Some(&r2));
            let gs = &cx2.vs.git;
            gs.token_input.set(String::new());
            gs.connecting.set(false);
            load(&cx2);
            cx2.deps.host.git_guard_end();
            match error {
                Some(e) => cx2.deps.host.toast("⚠️", &e, true),
                None => cx2.deps.host.toast("✓", &r2, false),
            }
        },
    );
}

fn connected(cx: &Ctx, live: bool) -> Vec<View> {
    let p = palette();
    let info = cx.vs.git.info.get();
    let remote = info.as_ref().map(|i| i.remote_url.clone()).or_else(|| Settings.git_remote()).unwrap_or_else(|| "—".into());
    let syncing = cx.deps.host.git_sync_in_flight() || cx.vs.git.connecting.get();
    let state = if syncing {
        HStack::new(views![spinner(12.0), Text::new(cx.t(Key::SettingsSyncing)).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size()])
            .spacing(6.0)
            .into_view()
    } else {
        pill(cx.t(Key::SettingsSynced), true)
    };
    let head = HStack::new(views![
        github_tile(),
        VStack::new(views![
            css_lh_font(
                Text::new(display_url(&remote))
                    .font(Font::system_mono(12.5, FontWeight::Regular))
                    .foreground(p.tx)
                    .line_limit(Some(1))
                    .truncation_mode(TruncationMode::Middle),
                &Font::system_mono(12.5, FontWeight::Regular),
                BODY_LH,
            ),
            css_lh(
                Text::new(subtitle(cx, info.as_ref())).font(ui_font(11.5, FontWeight::Regular)).foreground(p.tx3).fixed_size(),
                11.5,
                FontWeight::Regular,
                BODY_LH,
            ),
        ])
        .alignment(HAlign::Leading)
        .spacing(2.0)
        .max_width_infinity_leading(),
        state.fixed_size(),
    ])
    .spacing(12.0);
    let (sync, disconnect) = (cx.clone(), cx.clone());
    let actions = HStack::new(views![
        btn(cx.t(Key::SettingsSyncNow), BtnKind::Normal, Some(Glyph::Refresh), move || sync_now(&sync)),
        btn(cx.t(Key::SettingsDisconnect), BtnKind::GhostDanger, None, move || disconnect_git(&disconnect)),
    ])
    .spacing(8.0);
    let repo = card(vec![CardItem::row(pad(VStack::new(views![head, actions]).alignment(HAlign::Leading).spacing(12.0)))]);

    let freq_items = GitSyncFrequency::ALL.iter().map(|&f| SegmentItem::new(f, freq_label(cx, f))).collect();
    let freq = sage_segmented(
        freq_items,
        Binding::new(
            || Settings.git_freq(),
            |f| {
                Settings.set_git_freq(f);
                kit_ui::invalidate();
            },
        ),
        true,
    );
    let sync_card = card(vec![
        CardItem::row(row(
            cx.t(Key::SettingsAutoSync),
            Some(cx.t(Key::SettingsAutoSyncSub)),
            sage_toggle(Binding::new(
                || Settings.git_autosync(),
                |v| {
                    Settings.set_git_autosync(v);
                    kit_ui::invalidate();
                },
            )),
        )),
        CardItem::row(stack_row(cx.t(Key::SettingsSyncFrequency), Some(cx.t(Key::SettingsSyncFrequencySub)), freq)),
    ]);

    let mut out = vec![repo, sync_card];
    let commits = cx.vs.git.commits.get();
    if live && !commits.is_empty() {
        let mut items = vec![card_head(cx.t(Key::SettingsRecentCommits), None)];
        let now = SystemTime::now();
        items.extend(commits.iter().map(|c| CardItem::row(commit_row(cx, c, now))));
        out.push(card(items));
    }
    out
}

/// `.commit`: hash (mono 11.5 accent) · subject (12.5, one line) · relative time (11.5 `tx3`).
fn commit_row(cx: &Ctx, c: &GitCommit, now: SystemTime) -> View {
    let p = palette();
    HStack::new(views![
        css_lh_font(
            Text::new(c.short_hash.as_str()).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(p.ac).fixed_size(),
            &Font::system_mono(11.5, FontWeight::Regular),
            BODY_LH,
        ),
        css_lh(
            Text::new(c.subject.as_str()).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1)),
            12.5,
            FontWeight::Regular,
            BODY_LH,
        )
        .max_width_infinity_leading(),
        css_lh(
            Text::new(sage_core::formatting::relative_time(c.date, now, cx.lang)).font(ui_font(11.5, FontWeight::Regular)).foreground(p.tx3).fixed_size(),
            11.5,
            FontWeight::Regular,
            BODY_LH,
        ),
    ])
    .alignment(VAlign::FirstTextBaseline)
    .spacing(10.0)
    .padding_edges(Edges::VERTICAL, 10.0)
    .padding_edges(Edges::HORIZONTAL, super::chrome::CARD_PAD_X)
    .max_width_infinity_leading()
}

/// `syncNow()` through the shell's save guard; reloads info + commits afterwards.
fn sync_now(cx: &Ctx) {
    let reload = cx.clone();
    cx.deps.host.git_sync(Box::new(move |_| load(&reload)));
    kit_ui::invalidate();
}

/// `disconnectGit()`: remove `origin`, forget the vault's token and the cached remote.
fn disconnect_git(cx: &Ctx) {
    let Some(vault) = cx.deps.host.vault() else { return };
    let account = sage_core::secrets::git_token_account(&vault.root().to_string_lossy());
    let gs = cx.vs.git.clone();
    spawn_then(
        "sage-settings-git-disconnect",
        move || {
            vault.git().disconnect();
            sage_core::secrets::delete(&account);
        },
        move |()| {
            Settings.set_git_remote(None);
            gs.info.set(None);
            gs.commits.set(Vec::new());
        },
    );
}

/// 34-pt `bg3` tile with the GitHub mark (`.gh`).
fn github_tile() -> View {
    let p = palette();
    ZStack::new(views![RoundedRectangle::new(9.0).fill(p.bg3), github_mark(18.0, p.tx)]).frame(FrameSpec::fixed(34.0, 34.0))
}

/// «Ветка main · синхр. 5 мин назад».
fn subtitle(cx: &Ctx, info: Option<&GitRepoInfo>) -> String {
    let branch = info.map(|i| i.branch.as_str()).unwrap_or("main");
    let mut line = format!("{} {branch}", cx.t(Key::SettingsBranch));
    if let Some(date) = info.and_then(|i| i.last_sync) {
        let rel = sage_core::formatting::relative_or_just_now(date, SystemTime::now(), cx.t(Key::CommonJustNow), cx.lang);
        line.push_str(&format!(" · {} {rel}", cx.t(Key::SettingsLastSync)));
    }
    line
}

fn freq_label(cx: &Ctx, f: GitSyncFrequency) -> &'static str {
    cx.t(match f {
        GitSyncFrequency::OnChange => Key::SettingsFreqOnChange,
        GitSyncFrequency::Every5Min => Key::SettingsFreqEvery5,
        GitSyncFrequency::Hourly => Key::SettingsFreqHourly,
        GitSyncFrequency::Manual => Key::SettingsFreqManual,
    })
}

/// `gitDisplayURL`: `git@host:path` → `host/path`, scheme and `.git` dropped.
pub(crate) fn display_url(raw: &str) -> String {
    let mut s = raw.to_owned();
    if let Some(rest) = s.strip_prefix("git@") {
        s = rest.replace(':', "/");
    }
    s = s.replace("https://", "").replace("http://", "");
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_owned();
    }
    if s.is_empty() { "—".to_owned() } else { s }
}

#[cfg(test)]
mod tests {
    use super::display_url;

    #[test]
    fn display_url_matches_swift() {
        assert_eq!(display_url("https://github.com/user/vault.git"), "github.com/user/vault");
        assert_eq!(display_url("git@github.com:user/vault.git"), "github.com/user/vault");
        assert_eq!(display_url("http://example.com/x"), "example.com/x");
        assert_eq!(display_url(""), "—");
    }
}
