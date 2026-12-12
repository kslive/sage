//! Menu-bar extra (`MenuBarExtra("Sage", systemImage: "sparkle")` + `.menuBarExtraStyle(.window)`,
//! `AppShellFeature/Sources/TrayMenuView.swift`): a 280 pt panel on `bg2` — spark logo, «Sage», status dot
//! «<model> · running locally / DeepSeek cloud»; after onboarding New chat / Search / Settings; always Quit.
//! Row actions close the panel, run, then activate the app (`trayAction`). Present even during onboarding;
//! removed from the menu bar in QA runs (`SAGE_QA=1`).

use std::rc::Rc;

use kit_ui::appkit::{StatusItem, StatusPanel};
use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_design::prelude::*;
use sage_design::tokens::{SageViewExt, Radius, palette};
use sage_design::typography::{SageTextStyle, SageTypeExt, sage_font};

use crate::model::{AppModel, SettingsTab};

pub const WIDTH: f64 = 280.0;

/// Which row was chosen (tests / QA).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    NewChat,
    Search,
    Settings,
    Quit,
}

/// Runs a tray action on the model (`trayAction { … }` bodies).
pub fn perform(model: &AppModel, a: TrayAction) {
    match a {
        TrayAction::NewChat => model.open_chat(sage_core::chat_model::ChatContext::Vault),
        TrayAction::Search => model.open_search(),
        TrayAction::Settings => model.open_settings(SettingsTab::General),
        TrayAction::Quit => kit_ui::appkit::app::terminate(),
    }
}

fn row(icon: &str, title: &str, action: impl Fn() + 'static) -> View {
    let p = palette();
    Button::new(
        action,
        HStack::new(views![
            Image::system(icon).font(Font::system(13.0, FontWeight::Regular)).foreground(p.tx2).frame(FrameSpec::new().width(18.0)),
            Text::new(title).sage_type(SageTextStyle::Ui).foreground(p.tx),
            Spacer::min_length(0.0),
        ])
        .spacing(10.0)
        .padding_edges(Edges::HORIZONTAL, 9.0)
        .padding_edges(Edges::VERTICAL, 7.0)
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .hover_highlight(p.bgh, Radius::SM)
}

/// `TrayMenuView`. `act` closes the panel, performs the action and activates the app.
pub fn tray_view(model: &Rc<AppModel>, act: Rc<dyn Fn(TrayAction)>) -> View {
    let p = palette();
    let st = model.engine_status.get();
    let ready = model.onboarded.get();
    let a = |x: TrayAction| {
        let act = act.clone();
        move || act(x)
    };
    let divider = || Divider::new().overlay(Rectangle::new().fill(p.bd)).padding_edges(Edges::VERTICAL, 4.0);
    let status = format!("{} · {}", st.model, if st.cloud { t(Key::AppCloudRunning) } else { t(Key::TrayStatusRunning) });
    VStack::new(views![
        HStack::new(views![
            spark_logo(18.0, p.ac),
            VStack::new(views![
                Text::new(sage_core::APP_NAME).font(sage_font(13.0, FontWeight::Semibold)).foreground(p.tx),
                HStack::new(views![
                    status_dot(6.0, None),
                    Text::new(status).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2),
                ])
                .spacing(5.0),
            ])
            .alignment(HAlign::Leading)
            .spacing(2.0),
        ])
        .spacing(9.0)
        .padding_edges(Edges::HORIZONTAL, 9.0)
        .padding_edges(Edges::VERTICAL, 8.0),
        divider(),
        ready.then(|| {
            VStack::new(views![
                row("bubble.left", t(Key::TrayNewChat), a(TrayAction::NewChat)),
                row("magnifyingglass", t(Key::TraySearch), a(TrayAction::Search)),
                row("gearshape", t(Key::TraySettings), a(TrayAction::Settings)),
                divider(),
            ])
            .alignment(HAlign::Leading)
            .spacing(0.0)
        }),
        row("power", t(Key::TrayQuit), a(TrayAction::Quit)),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    .padding(7.0)
    .frame(FrameSpec::new().width(WIDTH))
    .background(p.bg2)
}

/// The status item + its panel (kept alive by the app).
pub struct Tray {
    pub item: StatusItem,
    pub panel: StatusPanel,
    _host_model: Rc<AppModel>,
}

impl Tray {
    /// `activate` = `NSApp.activate` + show the main window.
    pub fn new(model: &Rc<AppModel>, activate: Rc<dyn Fn()>) -> Tray {
        let item = StatusItem::new();
        item.set_symbol("sparkle", sage_core::APP_NAME);
        let panel_slot: Rc<std::cell::RefCell<Option<StatusPanel>>> = Rc::default();
        let host = {
            let (m, slot) = (model.clone(), panel_slot.clone());
            Host::new(move || {
                let (m2, slot) = (Rc::downgrade(&m), slot.clone());
                let activate = activate.clone();
                tray_view(
                    &m,
                    Rc::new(move |a| {
                        if let Some(p) = slot.borrow().as_ref() {
                            p.close();
                        }
                        if let Some(m) = m2.upgrade() {
                            perform(&m, a);
                        }
                        if a != TrayAction::Quit {
                            activate();
                        }
                    }),
                )
            })
        };
        let panel = item.set_panel(host, Size { width: WIDTH, height: 200.0 });
        *panel_slot.borrow_mut() = Some(panel.clone());
        Tray { item, panel, _host_model: model.clone() }
    }
}
