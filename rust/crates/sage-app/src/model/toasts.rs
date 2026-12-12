//! `ToastCenter` (`AppShellFeature/Sources/ToastCenter.swift`): one toast at a time, auto-dismiss after
//! 2.8 s, a new toast replaces the current one (new id → the host animates out + in). Actionable toasts
//! carry a route the shell resolves (`RootView.openTaskRoute`).

use std::cell::{Cell, RefCell};

use kit_ui::prelude::*;
use sage_core::tasks::AITaskRoute;
use sage_design::toast::{TOAST_DURATION, Toast, ToastKind};

/// Where a toast's action button leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastRoute {
    Task(AITaskRoute),
}

pub struct ToastCenter {
    pub current: State<Option<Toast>>,
    route: RefCell<Option<ToastRoute>>,
    next_id: Cell<u64>,
    timer: RefCell<Option<Timer>>,
}

impl Default for ToastCenter {
    fn default() -> Self {
        ToastCenter { current: State::new(None), route: RefCell::new(None), next_id: Cell::new(1), timer: RefCell::new(None) }
    }
}

impl ToastCenter {
    fn next(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    /// `show(_:)`: replaces the current toast and restarts the 2.8 s timer.
    pub fn show(&self, icon: &str, text: &str, kind: ToastKind, subtitle: Option<String>, action: Option<(String, ToastRoute)>) {
        let mut t = Toast::new(self.next(), icon, text, kind);
        t.subtitle = subtitle;
        let route = action.map(|(label, route)| {
            t.action_label = Some(label);
            route
        });
        *self.route.borrow_mut() = route;
        let current = self.current.clone();
        let id = t.id;
        with_animation(sage_design::motion::SageMotion::pop(), || self.current.set(Some(t)));
        // Dropping the previous timer cancels it (`dismissTask?.cancel()`).
        *self.timer.borrow_mut() = Some(Timer::once(TOAST_DURATION, move || {
            if current.with(|c| c.as_ref().map(|t| t.id)) == Some(id) {
                with_animation(sage_design::motion::SageMotion::pop(), || current.set(None));
            }
        }));
    }

    pub fn success(&self, icon: &str, text: &str) {
        self.show(icon, text, ToastKind::Success, None, None);
    }

    pub fn error(&self, icon: &str, text: &str) {
        self.show(icon, text, ToastKind::Error, None, None);
    }

    /// Route of the current actionable toast.
    pub fn current_route(&self) -> Option<ToastRoute> {
        self.current.with(|c| c.is_some()).then(|| self.route.borrow().clone()).flatten()
    }

    pub fn dismiss(&self) {
        self.timer.borrow_mut().take();
        *self.route.borrow_mut() = None;
        with_animation(sage_design::motion::SageMotion::pop(), || self.current.set(None));
    }
}
