//! Основные (`SettingsView.swift:120-137`): interface language (live), notes folder (+ «Изменить»),
//! launch at login (mirrors `SMAppService`), spell check. One card (mockup `general`).

use kit_ui::prelude::*;
use sage_core::localization::{AppLanguage, Key};
use sage_core::settings::Settings;
use sage_design::prelude::*;

use super::chrome::{BtnKind, CardItem, btn, card, row};
use super::worker::spawn_then;
use super::{Ctx, abbreviate_home};

pub(crate) fn general_tab(cx: &Ctx) -> Vec<View> {
    let host = cx.deps.host.clone();
    let vault = Settings.vault_path().map(|p| abbreviate_home(&p)).unwrap_or_else(|| "—".to_owned());
    let load = cx.clone();
    vec![card(vec![
        CardItem::row(row(cx.t(Key::SettingsLanguage), Some(cx.t(Key::SettingsLanguageSub)), language_segmented())),
        CardItem::row(row(
            cx.t(Key::SettingsVault),
            Some(&vault),
            btn(cx.t(Key::SettingsChange), BtnKind::Normal, None, move || host.change_vault()),
        )),
        CardItem::row(row(cx.t(Key::SettingsStartup), Some(cx.t(Key::SettingsStartupSub)), sage_toggle(launch_binding(cx)))),
        CardItem::row(row(
            cx.t(Key::SettingsSpellcheck),
            Some(cx.t(Key::SettingsSpellcheckSub)),
            sage_toggle(Binding::new(
                || Settings.spellcheck(),
                |v| {
                    Settings.set_spellcheck(v);
                    kit_ui::invalidate();
                },
            )),
        )),
    ])
    .on_appear(move || load_launch_state(&load))]
}

/// «Русский | English» (accent thumb): writes `sage.language`, switches strings live.
fn language_segmented() -> View {
    let items = AppLanguage::ALL.iter().map(|&l| SegmentItem::new(l, l.native_name())).collect();
    sage_segmented(
        items,
        Binding::new(
            || Settings.language(),
            |l| {
                if Settings.language() != l {
                    Settings.set_language(l);
                    kit_ui::invalidate();
                }
            },
        ),
        true,
    )
}

/// First read of the login item's real state (XPC → worker), once per Settings view.
fn load_launch_state(cx: &Ctx) {
    if cx.vs.launch.get().is_some() {
        return;
    }
    // Shown value until the read lands: the stored wish (`sage.gen.launch`, default true).
    cx.vs.launch.set_if_changed(Some(Settings.launch_at_login()));
    let (state, item) = (cx.vs.launch.clone(), cx.deps.login_item.clone());
    spawn_then("sage-login-item", move || item.is_enabled(), move |on| state.set_if_changed(Some(on)));
}

/// `SageToggle(isOn: $settings.launchAtLogin)`: persists the wish (`sage.gen.launch`; migration M8 never
/// re-enables it after the user turned it off), then registers/unregisters off the main thread and
/// shows the ACTUAL `SMAppService` state.
fn launch_binding(cx: &Ctx) -> Binding<bool> {
    let (get, set) = (cx.vs.launch.clone(), cx.vs.launch.clone());
    let item = cx.deps.login_item.clone();
    Binding::new(
        move || get.get().unwrap_or(true),
        move |on| {
            Settings.set_launch_at_login(on);
            set.set(Some(on));
            let (state, item) = (set.clone(), item.clone());
            spawn_then("sage-login-item", move || item.set_enabled(on), move |actual| state.set(Some(actual)));
        },
    )
}
