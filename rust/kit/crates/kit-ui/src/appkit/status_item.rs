//! `NSStatusItem` for SwiftUI's `MenuBarExtra`: SF Symbol label and either a menu rebuilt from
//! a closure every time it opens (`menuNeedsUpdate:`, `.menuBarExtraStyle(.menu)`), so titles and
//! Pause/Resume/Stop always reflect current state — or a window panel the button toggles
//! (`.menuBarExtraStyle(.window)`, [`StatusPanel`]).

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSImage, NSMenu, NSScreen, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
use objc2_foundation::{NSObjectProtocol, NSString};

use super::app::mtm;
use super::dynamic_menu::{refill, MenuSource};
use super::status_panel::{PanelAnchor, StatusPanel};
use crate::geometry::Size;
use crate::host::Host;
use crate::native::MenuItem;

pub struct StatusItem {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    source: Retained<MenuSource>,
    removed: Cell<bool>,
    panel: RefCell<Option<StatusPanel>>,
    /// The button's target while a panel is set (the button holds it weakly).
    panel_target: RefCell<Option<Retained<NSObject>>>,
}

impl StatusItem {
    /// `NSStatusBar.system.statusItem(withLength: .variable)`.
    pub fn new() -> StatusItem {
        let mtm = mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let source = MenuSource::new(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        item.setMenu(Some(&menu));
        StatusItem { item, menu, source, removed: Cell::new(false), panel: RefCell::new(None), panel_target: RefCell::new(None) }
    }

    /// SF Symbol label (`waveform` idle, `waveform.circle.fill` while recording); template image
    /// so the menu bar tints it.
    pub fn set_symbol(&self, name: &str, accessibility: &str) {
        let Some(button) = self.item.button(mtm()) else { return };
        let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            Some(&NSString::from_str(accessibility)),
        );
        if let Some(img) = &img {
            img.setTemplate(true);
        }
        button.setImage(img.as_deref());
    }

    /// Menu content, rebuilt on every open.
    pub fn set_menu(&self, build: impl Fn() -> Vec<MenuItem> + 'static) {
        refill(&self.menu, &build(), false);
        self.source.set_build(build);
    }

    /// `MenuBarExtra(.window)`: the item's button toggles a [`StatusPanel`] hosting `host`
    /// (`size` = initial content size; it then follows the host's ideal size), hung under the
    /// item. Replaces the menu (and a previous panel). The handle is also kept by the item.
    pub fn set_panel(&self, host: Host, size: Size) -> StatusPanel {
        let item = self.item.clone();
        let panel = StatusPanel::new(host, size, move || status_anchor(&item));
        let item = self.item.clone();
        panel.set_highlight(move |on| set_button_highlighted(&item, on));
        self.item.setMenu(None);
        let target = panel.toggle_target();
        if let Some(button) = self.item.button(mtm()) {
            // SAFETY: the target outlives the binding (kept in `panel_target`); `toggle:` exists.
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(sel!(toggle:)));
            }
        }
        let old = self.panel.replace(Some(panel.clone()));
        if let Some(old) = old {
            old.close();
        }
        *self.panel_target.borrow_mut() = Some(target);
        panel
    }

    /// The panel set with [`set_panel`](Self::set_panel).
    pub fn panel(&self) -> Option<StatusPanel> {
        self.panel.borrow().clone()
    }

    /// Takes the item out of the menu bar; its menu keeps working programmatically
    /// (`rebuild_now`). Unlike `isVisible = false`, this persists nothing: AppKit writes
    /// `NSStatusItem VisibleCC <autosave name>` into the app's defaults domain for a hidden item,
    /// which would hide the icon in every later launch sharing the bundle id.
    pub fn remove_from_menu_bar(&self) {
        // Idempotent: `Drop` removes too, and the item must leave the bar exactly once.
        if !self.removed.replace(true) {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }

    pub fn ns_status_item(&self) -> &NSStatusItem {
        &self.item
    }

    /// Current menu (for tests: triggers the same rebuild `menuNeedsUpdate:` does).
    pub fn rebuild_now(&self) -> Retained<NSMenu> {
        self.source.rebuild(&self.menu);
        self.menu.clone()
    }
}

/// The status button's window and its screen (`MenuBarExtraWindow.windowOrigin(for:)` inputs).
fn status_anchor(item: &NSStatusItem) -> Option<PanelAnchor> {
    let mtm = mtm();
    let window = item.button(mtm)?.window()?;
    let screen = window.screen().or_else(|| NSScreen::mainScreen(mtm))?;
    Some(PanelAnchor { rect: window.frame(), screen: screen.frame(), window_number: window.windowNumber() })
}

/// SwiftUI: `statusItem.setButtonHighlighted(_:)` (private; the item keeps the pressed look while
/// the panel is open); the public `button.highlight(_:)` when it is missing.
fn set_button_highlighted(item: &NSStatusItem, on: bool) {
    if item.respondsToSelector(sel!(setButtonHighlighted:)) {
        // SAFETY: `-[NSStatusItem setButtonHighlighted:(BOOL)]` (macOS 26 runtime dump).
        let _: () = unsafe { msg_send![item, setButtonHighlighted: on] };
    } else if let Some(button) = item.button(mtm()) {
        button.highlight(on);
    }
}

impl Default for StatusItem {
    fn default() -> Self {
        StatusItem::new()
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        if let Some(panel) = self.panel.get_mut().take() {
            panel.close();
        }
        self.menu.setDelegate(None);
        self.remove_from_menu_bar();
    }
}
