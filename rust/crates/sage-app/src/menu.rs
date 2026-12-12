//! Main menu (`App/Sources/SageCommands.swift` + the menu SwiftUI generates for a `WindowGroup`), en/ru
//! strings from `sage-core` (no Chinese). 2.0 has a single main window: the WindowGroup's File ▸ New Window
//! (⌘N, a second window mirroring the global state) is dropped (decisions, specs/05 §5.11).
//!
//! | Menu | Item | Shortcut |
//! |---|---|---|
//! | Sage | Settings… | ⌘, |
//! | File | Find… / Delete | ⌘F / ⌘⌫ |
//! | View | Toggle Sidebar / Cycle Theme | ⌘S / ⇧⌘T |
//! | Go | Editor / Chat with Sage / Settings | ⌘1 / ⌘2 / ⌘3 |
//! | AI | Ask Sage… / Ask in chat | ⌘J / ⌘L |

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key as K, t};

use crate::model::{AppModel, AppView, SettingsTab};

/// Shortcut table (tests + docs): (menu key, char, modifiers).
pub const SHORTCUTS: &[(K, char, Modifiers)] = &[
    (K::MenuSettings, ',', Modifiers::COMMAND),
    (K::MenuFind, 'f', Modifiers::COMMAND),
    (K::MenuToggleSidebar, 's', Modifiers::COMMAND),
    (K::MenuCycleTheme, 't', Modifiers(Modifiers::COMMAND.0 | Modifiers::SHIFT.0)),
    (K::MenuEditorView, '1', Modifiers::COMMAND),
    (K::MenuChatView, '2', Modifiers::COMMAND),
    (K::MenuSettingsView, '3', Modifiers::COMMAND),
    (K::MenuAskSage, 'j', Modifiers::COMMAND),
    (K::EditorAskInChat, 'l', Modifiers::COMMAND),
];

fn shortcut(k: K) -> (KeyEquivalent, Modifiers) {
    let (_, c, m) = SHORTCUTS.iter().find(|(key, _, _)| *key == k).copied().expect("shortcut");
    (KeyEquivalent::Char(c), m)
}

fn item(model: &Rc<AppModel>, k: K, f: impl Fn(&AppModel) + 'static) -> MenuItem {
    let m = Rc::downgrade(model);
    let (key, mods) = shortcut(k);
    MenuItem::action(t(k), move || {
        if let Some(m) = m.upgrade() {
            f(&m);
        }
    })
    .key(key, mods)
}

/// The full main menu for the current language. `show_main` = Window ▸ «Sage» (reopen the main window).
pub fn main_menu(model: &Rc<AppModel>, app_name: &str, show_main: Rc<dyn Fn()>) -> Vec<MenuItem> {
    let cmd = Modifiers::COMMAND;
    let k = KeyEquivalent::Char;
    let weak = Rc::downgrade(model);
    let delete = MenuItem::action(t(K::CommonDelete), move || {
        if let Some(m) = weak.upgrade() {
            m.delete_selected();
        }
    })
    .key(KeyEquivalent::Key(Key::Delete), cmd);
    vec![
        MenuItem::submenu(
            app_name,
            vec![
                MenuItem::standard(&format!("About {app_name}"), "orderFrontStandardAboutPanel:"),
                MenuItem::separator(),
                item(model, K::MenuSettings, |m| m.open_settings(SettingsTab::General)),
                MenuItem::separator(),
                MenuItem::submenu("Services", vec![]),
                MenuItem::separator(),
                MenuItem::standard(&format!("Hide {app_name}"), "hide:").key(k('h'), cmd),
                MenuItem::standard("Hide Others", "hideOtherApplications:").key(k('h'), cmd | Modifiers::OPTION),
                MenuItem::standard("Show All", "unhideAllApplications:"),
                MenuItem::separator(),
                MenuItem::standard(&format!("Quit {app_name}"), "terminate:").key(k('q'), cmd),
            ],
        ),
        MenuItem::submenu(
            "File",
            vec![
                MenuItem::standard("Close", "performClose:").key(k('w'), cmd),
                MenuItem::separator(),
                item(model, K::MenuFind, |m| m.open_search()),
                delete,
            ],
        ),
        MenuItem::submenu(
            t(K::MenuEdit),
            vec![
                MenuItem::standard("Undo", "undo:").key(k('z'), cmd),
                MenuItem::standard("Redo", "redo:").key(k('z'), cmd | Modifiers::SHIFT),
                MenuItem::separator(),
                MenuItem::standard("Cut", "cut:").key(k('x'), cmd),
                MenuItem::standard("Copy", "copy:").key(k('c'), cmd),
                MenuItem::standard("Paste", "paste:").key(k('v'), cmd),
                MenuItem::standard("Delete", "delete:"),
                MenuItem::standard("Select All", "selectAll:").key(k('a'), cmd),
            ],
        ),
        MenuItem::submenu(
            "View",
            vec![
                item(model, K::MenuToggleSidebar, |m| m.toggle_sidebar()),
                item(model, K::MenuCycleTheme, |m| m.cycle_theme(false)),
            ],
        ),
        MenuItem::submenu(
            t(K::MenuGoMenu),
            vec![
                item(model, K::MenuEditorView, |m| m.go(AppView::Editor)),
                item(model, K::MenuChatView, |m| m.go(AppView::Chat)),
                item(model, K::MenuSettingsView, |m| m.open_settings(m.router.settings_tab.get())),
            ],
        ),
        MenuItem::submenu(
            t(K::MenuAiMenu),
            vec![item(model, K::MenuAskSage, |m| m.invoke_inline_ai()), item(model, K::EditorAskInChat, |m| m.ask_in_chat())],
        ),
        MenuItem::submenu(
            "Window",
            vec![
                MenuItem::standard("Minimize", "performMiniaturize:").key(k('m'), cmd),
                MenuItem::standard("Zoom", "performZoom:"),
                MenuItem::separator(),
                MenuItem::action(app_name, move || show_main()),
                MenuItem::separator(),
                MenuItem::standard("Bring All to Front", "arrangeInFront:"),
            ],
        ),
        MenuItem::submenu("Help", vec![MenuItem::standard(&format!("{app_name} Help"), "showHelp:").key(k('?'), cmd)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_unique_and_complete() {
        let mut seen = std::collections::HashSet::new();
        for (_, c, m) in SHORTCUTS {
            assert!(seen.insert((*c, m.0)), "duplicate shortcut {c}");
        }
        assert_eq!(SHORTCUTS.len(), 9);
        // No ⌘N: single main window.
        assert!(!SHORTCUTS.iter().any(|(_, c, _)| *c == 'n'));
    }

    #[test]
    fn menu_strings_have_no_chinese() {
        for lang in [sage_core::localization::AppLanguage::En, sage_core::localization::AppLanguage::Ru] {
            for (k, _, _) in SHORTCUTS {
                let s = sage_core::localization::tr(lang, *k);
                assert!(!s.is_empty());
                assert!(!s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)), "{s}");
            }
        }
    }
}
