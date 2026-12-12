//! Search palette (W04 UI, 1.1.0 `SearchFeature`: `SearchView` + `SearchViewModel`) on top of
//! `sage_vault::search::SearchIndex`. Opened by ⌘F / ⌘K, the sidebar «Search ⌘F» row and the tray
//! (SageShell owns the `open` state and the shortcuts).
//!
//! Behaviour = 1.1.0: field + ESC chip, «Недавние» (real recents, `sage.search.recents`, decision),
//! 250 ms debounce with a skeleton while searching, ≤ 20 rows, «Спросить Sage: «q»» row; ↑/↓ move
//! the selection (the ask row included), ↩ opens / asks, Esc and a click on the scrim close; the
//! overlay fades in/out with `SageMotion::fade`. 2.0 additions (`rank`): date rows and loose name
//! matches (notes + folders) appended after the 1.1.0 rows; folder rows and the folder chip of a
//! note reveal the folder in the sidebar, ⌘↩ reveals the selected row's folder; the list scrolls to
//! the keyboard selection. All matching runs on the palette worker; main only applies results.

mod labels;
pub mod rank;
mod view;
mod worker;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use kit_platform::http::CancelToken;
use kit_platform::main_thread::run_on_main;
use kit_ui::prelude::*;
use sage_core::settings::Settings;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

pub use rank::{PaletteRow, RowKind};
pub use view::{PanelState, panel_body, search_overlay};

use worker::{Job, Output, Worker};

/// 1.1.0 `SearchViewModel` debounce before a query runs.
pub const DEBOUNCE: f64 = 0.25;
/// 1.1.0 list height cap.
pub const MAX_LIST_HEIGHT: f64 = 420.0;

/// What the palette asks the app to do. The palette closes itself after each.
#[derive(Clone)]
pub struct PaletteActions {
    /// Open a note in the editor (1.1.0 `onOpen`: select file, go to the editor).
    pub open_note: Rc<dyn Fn(RelPath)>,
    /// Reveal a folder in the sidebar (expand its ancestors, select it).
    pub reveal: Rc<dyn Fn(RelPath)>,
    /// 1.1.0 `onAsk`: the trimmed query; empty → open the vault chat, else ask the vault.
    pub ask: Rc<dyn Fn(String)>,
}

/// The palette model (main thread). One per vault; the overlay view is [`search_overlay`].
#[derive(Clone)]
pub struct SearchPalette(Rc<Inner>);

struct Inner {
    id: u64,
    open: State<bool>,
    query: State<String>,
    loading: State<bool>,
    results: State<labels::Page>,
    recent: State<labels::Page>,
    style: Cell<Option<labels::Style>>,
    selected: State<usize>,
    /// Row under the pointer (path, or `view::ASK_HOVER_KEY`): one hover state for the whole list.
    hovered: State<Option<String>>,
    scroll: ScrollProxy,
    /// The six one-line recents always fit. Mount the native scroll view
    /// only once a long result page arrives, and retain it until dismissal.
    scrolling: Cell<bool>,
    generation: Cell<u64>,
    recent_generation: Cell<u64>,
    debounce: RefCell<Option<Timer>>,
    cancel: RefCell<Option<CancelToken>>,
    actions: PaletteActions,
    worker: Worker,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Live palettes by id: worker results hop to main and find their model here.
    static LIVE: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(c) = self.cancel.get_mut().take() {
            c.cancel();
        }
        let id = self.id;
        let _ = LIVE.try_with(|m| m.borrow_mut().remove(&id));
    }
}

impl SearchPalette {
    /// `open` is the router's `searchOpen` (SageShell sets it; the palette clears it on close).
    pub fn new(index: SearchIndex, vault: Vault, open: State<bool>, actions: PaletteActions) -> SearchPalette {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let deliver: worker::Deliver = Arc::new(move |out: Output| run_on_main(move || deliver_on_main(id, out)));
        let inner = Rc::new(Inner {
            id,
            open,
            query: State::new(String::new()),
            loading: State::new(false),
            results: State::new(labels::Page::default()),
            recent: State::new(labels::Page::default()),
            style: Cell::new(None),
            selected: State::new(0),
            hovered: State::new(None),
            scroll: ScrollProxy::new(),
            scrolling: Cell::new(false),
            generation: Cell::new(0),
            recent_generation: Cell::new(0),
            debounce: RefCell::new(None),
            cancel: RefCell::new(None),
            actions,
            worker: Worker::spawn(index, vault, deliver),
        });
        LIVE.with(|m| m.borrow_mut().insert(id, Rc::downgrade(&inner)));
        SearchPalette(inner)
    }

    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }

    pub fn open(&self) {
        if !self.is_open() {
            self.0.open.set(true);
        }
    }

    pub fn close(&self) {
        if self.is_open() {
            self.0.open.set(false);
        }
    }

    pub fn toggle(&self) {
        self.0.open.set(!self.is_open());
    }

    /// Field text.
    pub fn query(&self) -> String {
        self.0.query.get()
    }

    /// A query result is pending (skeleton on first search, then retained rows + spinner).
    pub fn is_loading(&self) -> bool {
        self.0.loading.get()
    }

    /// The rows on screen: «Недавние» for an empty query, else the results.
    pub fn rows(&self) -> Rc<[PaletteRow]> {
        self.page().rows
    }

    fn page(&self) -> labels::Page {
        if self.0.query.with(String::is_empty) { self.0.recent.get() } else { self.0.results.get() }
    }

    /// Index of the keyboard selection; `rows().len()` = the ask row.
    pub fn selected(&self) -> usize {
        self.0.selected.get()
    }

    /// The field changed (1.1.0 `onChange(of: vm.query)`: selection back to 0, then `onQueryChange`).
    pub fn set_query(&self, q: String) {
        if self.0.query.with(|cur| *cur == q) {
            return;
        }
        // Keep recents mounted during the first debounce too. The searching
        // heading and spinner signal the pending query. All row actions check
        // loading and membership before acting. A cold list uses skeletons.
        if self.0.query.with(String::is_empty) && !q.is_empty() {
            let recent = self.0.recent.get();
            if !recent.rows.is_empty() {
                self.0.results.set(recent);
            }
        }
        self.0.query.set(q);
        self.0.selected.set_if_changed(0);
        self.0.hovered.set_if_changed(None);
        if self.0.scrolling.get() {
            self.0.scroll.scroll_to(view::RowId::Top, Some(UnitPoint::TOP));
        }
        self.on_query_change();
    }

    /// Pointer entered / left the row with `key`.
    fn set_hovered(&self, key: &str, inside: bool) {
        let now = self.0.hovered.with(|h| h.as_deref() == Some(key));
        if inside && !now {
            self.0.hovered.set(Some(key.to_owned()));
        } else if !inside && now {
            self.0.hovered.set(None);
        }
    }

    /// ↑ (`-1`) / ↓ (`+1`): clamped to 0…ask row; the list follows the selection.
    pub fn move_selection(&self, delta: i32) {
        if self.is_loading() { return; }
        let ask = self.rows().len();
        let cur = self.selected();
        let next = if delta < 0 { cur.saturating_sub(delta.unsigned_abs() as usize) } else { (cur + delta as usize).min(ask) };
        if next != cur {
            self.0.selected.set(next);
            if self.0.scrolling.get() {
                self.0.scroll.scroll_to(view::row_id(&self.rows(), next), None);
            }
        }
    }

    /// ↩ (1.1.0 `submitSelection`): the selected row, else ask.
    pub fn submit(&self) {
        if self.is_loading() { return; }
        let rows = self.rows();
        match rows.get(self.selected()) {
            Some(row) => self.activate(row),
            None => self.ask(),
        }
    }

    /// ⌘↩: reveal the selected row's folder (the ask row: nothing).
    pub fn reveal_selected(&self) {
        if let Some(row) = self.rows().get(self.selected()) {
            self.reveal(row);
        }
    }

    /// Click / ↩ on a row: a note opens, a folder is revealed.
    pub fn activate(&self, row: &PaletteRow) {
        if self.is_loading() || !self.rows().contains(row) { return; }
        match row.kind {
            RowKind::Note => {
                let open_note = self.0.actions.open_note.clone();
                let path = row.path.clone();
                self.close();
                open_note(path);
            }
            RowKind::Folder => self.reveal(row),
        }
    }

    /// Reveal `row`'s folder in the sidebar.
    pub fn reveal(&self, row: &PaletteRow) {
        if self.is_loading() || !self.rows().contains(row) { return; }
        let reveal = self.0.actions.reveal.clone();
        let target = row.reveal_target();
        self.close();
        reveal(target);
    }

    /// The ask row (1.1.0 `onAsk(vm.query)` + RootView trim).
    pub fn ask(&self) {
        let ask = self.0.actions.ask.clone();
        let q = self.query().trim().to_owned();
        self.close();
        ask(q);
    }

    /// Fetch recents once mounted. The sole input gets focus on its first render.
    fn did_appear(&self) {
        let g = self.0.recent_generation.get() + 1;
        self.0.recent_generation.set(g);
        self.0.worker.send(Job::Recents { generation: g, stored: Settings.search_recents(), style: self.0.style.get() });
    }

    /// Overlay removed: drop pending work and start the next opening from a clean state (1.1.0
    /// creates a fresh `SearchView` each time).
    fn did_disappear(&self) {
        self.0.scrolling.set(false);
        self.cancel_pending();
        self.0.worker.send(Job::Dismiss);
        self.0.generation.set(self.0.generation.get() + 1);
        self.0.query.set(String::new());
        self.0.selected.set(0);
        self.0.loading.set(false);
        self.0.results.set(labels::Page::default());
        self.0.hovered.set(None);
    }

    fn cancel_pending(&self) {
        self.0.debounce.borrow_mut().take();
        if let Some(c) = self.0.cancel.borrow_mut().take() {
            c.cancel();
        }
    }

    /// 1.1.0 `onQueryChange`: cancel the previous search; empty → clear; else loading, then the
    /// query runs after [`DEBOUNCE`].
    fn on_query_change(&self) {
        self.cancel_pending();
        let generation = self.0.generation.get() + 1;
        self.0.generation.set(generation);
        if sage_core::formatting::normalized_search_key(&self.query()).is_empty() {
            self.0.results.set(labels::Page::default());
            self.0.loading.set(false);
            return;
        }
        self.0.loading.set(true);
        let cancel = CancelToken::new();
        *self.0.cancel.borrow_mut() = Some(cancel.clone());
        let weak = Rc::downgrade(&self.0);
        let timer = Timer::once(DEBOUNCE, move || {
            let Some(inner) = weak.upgrade() else { return };
            if cancel.is_cancelled() || inner.generation.get() != generation {
                return;
            }
            inner.worker.send(Job::Query { generation, text: inner.query.get(), style: inner.style.get(), cancel: cancel.clone() });
        });
        *self.0.debounce.borrow_mut() = Some(timer);
    }

    fn apply(&self, out: Output) {
        match out {
            Output::Recents { generation, rows, prepared } => {
                if generation == self.0.recent_generation.get() {
                    self.0.recent.set(labels::Page::new(rows, prepared));
                }
            }
            Output::Results { generation, rows, prepared } => {
                if generation == self.0.generation.get() {
                    if rows.len() > 4 {
                        self.0.scrolling.set(true);
                    }
                    self.0.results.set(labels::Page::new(rows, prepared));
                    self.0.loading.set(false);
                }
            }
        }
    }
}

fn deliver_on_main(id: u64, out: Output) {
    let inner = LIVE.with(|m| m.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(inner) = inner {
        SearchPalette(inner).apply(out);
    }
}
