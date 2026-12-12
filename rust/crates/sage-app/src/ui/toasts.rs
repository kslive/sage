//! `ToastHost(toasts)` in the shell's ZStack (`RootView.swift:132`): the current toast bottom-right,
//! `.move(edge: .trailing) + .opacity` with `SageMotion.pop` (the center animates its writes); only
//! actionable toasts take clicks, their button routes through `AppModel::toast_action`.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_design::toast::toast_host;

use crate::model::AppModel;

pub fn toasts_layer(model: &Rc<AppModel>) -> View {
    let current = model.toasts.current.get();
    let m = Rc::downgrade(model);
    let on_action: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(m) = m.upgrade() {
            m.toast_action();
        }
    });
    toast_host(current.as_ref(), Some(on_action))
}
