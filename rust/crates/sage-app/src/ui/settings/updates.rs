//! Обновления (`SettingsView.swift:505-634` + `UpdaterViewModel`; mockup `updates` / `updates-alt`):
//! status card (AppMark 44, version / phase line, «Актуально» pill or spinner) with the phase action
//! (Проверить сейчас · Обновить · honest download progress · Перезапустить · Повторить) and the
//! auto-update toggle. `.task { checkInBackground() }` on appear (throttled, 1.x cadence).

use std::time::SystemTime;

use kit_ui::prelude::*;
use kit_updater::{UpdateProgress, UpdateRelease, UpdaterPhase, UpdaterService};
use sage_core::localization::{Key, fill};
use sage_core::settings::Settings;
use sage_design::prelude::*;

use super::chrome::{BODY_LH, BtnKind, CardItem, ChromeExt, btn, card, css_lh, pad, pill, progress_line, row, spinner, ui_font};
use super::glyphs::Glyph;
use super::Ctx;

pub(crate) fn updates_tab(cx: &Ctx) -> Vec<View> {
    let updater = cx.deps.host.updater();
    let auto = match &updater {
        Some(u) => {
            let (g, s) = (u.clone(), u.clone());
            Binding::new(
                move || g.auto_update(),
                move |v| {
                    s.set_auto_update(v);
                    kit_ui::invalidate();
                },
            )
        }
        None => Binding::constant(false),
    };
    let check = updater.clone();
    let (sub, toggle) = if updater.is_some() {
        (Key::SettingsAutoUpdateSub, sage_toggle(auto))
    } else {
        (Key::SettingsUpdateDisabled, sage_toggle(auto).disabled(true).opacity(0.55))
    };
    vec![
        card(vec![CardItem::row(pad(status_block(cx, updater.as_ref())))]).on_appear(move || {
            if let Some(u) = &check {
                u.check_in_background();
            }
        }),
        card(vec![CardItem::row(row(cx.t(Key::SettingsAutoUpdate), Some(cx.t(sub)), toggle))]),
    ]
}

/// The status card content for the current phase.
fn status_block(cx: &Ctx, updater: Option<&UpdaterService>) -> View {
    let p = palette();
    let phase = updater.map(|u| u.phase()).unwrap_or(UpdaterPhase::Idle);
    let current = updater.map(|u| u.current_version()).unwrap_or_else(|| sage_core::APP_VERSION.to_owned());
    let last_check = updater.and_then(|u| u.last_check()).or_else(|| Settings.update_last_check());
    let you_have = format!("{} {current}", cx.t(Key::SettingsYouHaveVersion));
    let release = updater.and_then(pending_release);

    let (title, sub, sub_error): (String, String, bool) = match &phase {
        UpdaterPhase::Idle if updater.is_none() => (format!("Sage {current}"), cx.t(Key::SettingsTestBuild).to_owned(), false),
        UpdaterPhase::Idle | UpdaterPhase::UpToDate(_) => (format!("Sage {current}"), last_check_text(cx, last_check), false),
        UpdaterPhase::Checking => (format!("Sage {current}"), cx.t(Key::SettingsCheckingUpdates).to_owned(), false),
        UpdaterPhase::Available(r) => (available_title(cx, r), format!("{} · {you_have}", cx.size(r.size_bytes.max(0) as u64)), false),
        UpdaterPhase::Downloading(_) => match &release {
            Some(r) => (available_title(cx, r), you_have.clone(), false),
            None => (format!("Sage {current}"), cx.t(Key::SettingsDownloadingUpdate).to_owned(), false),
        },
        UpdaterPhase::Installing => (format!("Sage {current}"), cx.t(Key::SettingsInstallingUpdate).to_owned(), false),
        UpdaterPhase::ReadyToInstall(r) => (format!("Sage {} — {}", r.version, cx.t(Key::SettingsUpdateReady)), cx.t(Key::SettingsUpdatesSub).to_owned(), false),
        UpdaterPhase::Failed(m) => (cx.t(Key::SettingsUpdateFailed).to_owned(), m.clone(), true),
    };
    let trailing: Option<View> = match &phase {
        UpdaterPhase::Checking | UpdaterPhase::Downloading(_) | UpdaterPhase::Installing => Some(spinner(14.0)),
        UpdaterPhase::UpToDate(_) => Some(pill(cx.t(Key::SettingsUpToDate), true)),
        _ => None,
    };
    let head = HStack::new(views![
        app_mark(44.0),
        VStack::new(views![
            css_lh(Text::new(title).font(ui_font(14.0, FontWeight::Semibold)).foreground(p.tx).fixed_size(), 14.0, FontWeight::Semibold, BODY_LH),
            css_lh(
                Text::new(sub).font(ui_font(11.5, FontWeight::Regular)).foreground(if sub_error { p.error } else { p.tx3 }).fixed_size_axes(false, true),
                11.5,
                FontWeight::Regular,
                BODY_LH,
            ),
        ])
        .alignment(HAlign::Leading)
        .spacing(2.0)
        .max_width_infinity_leading(),
        trailing,
    ])
    .spacing(14.0);

    let action: Option<View> = match (&phase, updater) {
        (_, None) => None,
        (UpdaterPhase::Downloading(f), Some(u)) => Some(download_progress(cx, *f, release.as_ref(), u.download_progress())),
        (UpdaterPhase::Available(_), Some(u)) => {
            let u = u.clone();
            Some(btn(cx.t(Key::SettingsUpdateNow), BtnKind::Primary, None, move || u.update()))
        }
        (UpdaterPhase::ReadyToInstall(_), Some(u)) => {
            let u = u.clone();
            Some(btn(cx.t(Key::SettingsRestartNow), BtnKind::Primary, None, move || u.restart()))
        }
        (UpdaterPhase::Failed(_), Some(u)) => {
            let u = u.clone();
            Some(btn(cx.t(Key::SettingsRetryUpdate), BtnKind::Normal, Some(Glyph::Refresh), move || u.check_now()))
        }
        (UpdaterPhase::Installing, Some(_)) => None,
        (UpdaterPhase::Idle | UpdaterPhase::UpToDate(_) | UpdaterPhase::Checking, Some(u)) => {
            let u = u.clone();
            Some(btn(cx.t(Key::SettingsCheckNow), BtnKind::Normal, Some(Glyph::Refresh), move || u.check_now()).disabled(phase == UpdaterPhase::Checking))
        }
    };
    let host = cx.deps.host.clone();
    let tour = btn(&format!("{} 2.0", cx.t(Key::AppWhatsNewTitle)), BtnKind::Normal, Some(Glyph::Bolt), move || {
        host.replay_whats_new();
    })
    .id("replay-whats-new");
    // Keep progress at full width during a download, with its own status line.
    let actions = if matches!(phase, UpdaterPhase::Downloading(_)) {
        VStack::new(views![action, tour]).alignment(HAlign::Leading).spacing(12.0).into_view()
    } else {
        HStack::new(views![action, tour]).spacing(8.0).into_view()
    };
    VStack::new(views![head, actions]).alignment(HAlign::Leading).spacing(12.0).into_view()
}

/// «Доступна версия 2.0.1».
fn available_title(cx: &Ctx, r: &UpdateRelease) -> String {
    format!("{} {}", cx.t(Key::SettingsUpdateAvailable), r.version)
}

/// `.upd-p`: «Загрузка · 9,8 из 23,1 МБ» + bar + «42 %» — in-flight bytes from the updater (rule 9),
/// else the release size × fraction.
fn download_progress(cx: &Ctx, f: f64, release: Option<&UpdateRelease>, progress: Option<UpdateProgress>) -> View {
    let p = palette();
    let f = f.clamp(0.0, 1.0);
    let bytes = match (progress, release) {
        (Some(pr), _) if pr.total > 0 => Some((pr.received.max(0) as u64, pr.total as u64)),
        (_, Some(r)) if r.size_bytes > 0 => Some(((r.size_bytes as f64 * f) as u64, r.size_bytes as u64)),
        _ => None,
    };
    let text = match bytes {
        Some((done, total)) => {
            fill(cx.t(Key::SettingsUpdateDownloadingOf), &[("done", &cx.size(done)), ("total", &cx.size(total))])
        }
        None => cx.t(Key::SettingsDownloadingUpdate).to_owned(),
    };
    VStack::new(views![
        css_lh(Text::new(text).font(ui_font(11.5, FontWeight::Regular)).foreground(p.tx2).fixed_size(), 11.5, FontWeight::Regular, BODY_LH),
        progress_line(f, &format!("{} %", (f * 100.0).floor() as i64)),
    ])
    .alignment(HAlign::Leading)
    .spacing(6.0)
    .max_width_infinity_leading()
}

/// «Последняя проверка: 5 мин назад» (`lastCheckText`).
fn last_check_text(cx: &Ctx, last: Option<SystemTime>) -> String {
    match last {
        None => cx.t(Key::SettingsLastChecked).to_owned(),
        Some(date) => {
            let rel = sage_core::formatting::relative_or_just_now(date, SystemTime::now(), cx.t(Key::CommonJustNow), cx.lang);
            format!("{}: {rel}", cx.t(Key::SettingsLastChecked))
        }
    }
}

/// The release being downloaded / ready (Swift `pendingRelease`).
fn pending_release(u: &UpdaterService) -> Option<UpdateRelease> {
    match u.phase() {
        UpdaterPhase::Available(r) | UpdaterPhase::ReadyToInstall(r) => Some(r),
        _ => u.pending_release(),
    }
}
