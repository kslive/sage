//! Inline AI (⌘J) state of `EditorViewModel.swift:8-20,60-100,281-334,365-378` on `Agent::inline`:
//! the prompt bar / status / answer card state, a per-note stash so a generation survives note
//! switches, a generation counter so an interrupted run never clobbers the new one, and the intent
//! rules of `EditorView.swift:396-461` (pure deletion in code, edit vs answer, file ops → chat).
//!
//! Agent events arrive on the agent's thread; text deltas are coalesced and delivered to the main
//! thread at ≤ 30 Hz (ARCHITECTURE §5).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sage_ai::{Agent, AgentError, AgentEvent, InlineAction, InlineDoc, TurnHandle};
use sage_core::inline_intent::{InlineApply, inline_intent, is_pure_deletion};
use sage_core::localization::AppLanguage;

use super::io::{MainSender, Sched};

/// Minimum spacing of streamed updates on main (≤ 30 Hz).
pub const DELTA_INTERVAL: f64 = 1.0 / 30.0;

/// `InlineState` — one note's inline session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineState {
    pub bar_open: bool,
    pub prompt: String,
    pub result: String,
    pub streaming: bool,
    pub error: bool,
}

/// What `submit` decided (`EditorView.submitAI`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submit {
    /// Empty prompt: nothing happens.
    Nothing,
    /// «удали» on a selection: delete it in code, no model call.
    DeleteSelection,
    /// Run the model with this action.
    Run(InlineAction),
}

/// `EditorView.mentionsFileOp`: file/folder operations are the chat's job, never an inline edit.
pub fn mentions_file_op(raw: &str) -> bool {
    let p = raw.to_lowercase();
    let obj = ["файл", "папк", "заметк", "file", "folder", "note"];
    let verb = ["удали", "создай", "переимен", "перемест", "delete", "create", "rename", "move", "remove"];
    obj.iter().any(|o| p.contains(o)) && verb.iter().any(|v| p.contains(v))
}

/// `EditorView.submitAI` decision (`:396-424`).
pub fn decide_submit(prompt: &str, has_selection: bool) -> Submit {
    let p = prompt.trim();
    if p.is_empty() {
        return Submit::Nothing;
    }
    if has_selection && is_pure_deletion(p) {
        return Submit::DeleteSelection;
    }
    let intent = inline_intent(p, has_selection);
    let file_op = !has_selection && mentions_file_op(p);
    Submit::Run(if intent == InlineApply::Edit && !file_op { InlineAction::Transform } else { InlineAction::Ask })
}

/// The answer card shows the action's loading label (`aiLoadingLabel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingLabel {
    Thinking,
    Improving,
    Continuing,
    Summarizing,
}

pub fn loading_label(a: InlineAction) -> LoadingLabel {
    match a {
        InlineAction::Ask | InlineAction::Transform => LoadingLabel::Thinking,
        InlineAction::Improve => LoadingLabel::Improving,
        InlineAction::Continue => LoadingLabel::Continuing,
        InlineAction::Summary => LoadingLabel::Summarizing,
    }
}

#[derive(Default)]
struct Pending {
    text: String,
    end: Option<Result<(), AgentError>>,
    scheduled: bool,
}

struct Run {
    generation: u64,
    path: String,
    mode: InlineApply,
    handle: TurnHandle,
    pending: Arc<Mutex<Pending>>,
    last_drain: Option<Instant>,
    timer: Option<Box<dyn std::any::Any>>,
}

/// Main-thread inline AI model (one per editor).
pub struct InlineAi {
    pub cur: InlineState,
    pub apply_mode: InlineApply,
    pub last_action: InlineAction,
    /// Path of the note on screen (None = no note).
    path: Option<String>,
    stash: HashMap<String, InlineState>,
    generation: u64,
    run: Option<Run>,
    sched: Rc<dyn Sched>,
    me: Weak<RefCell<InlineAi>>,
    /// Called on main after every state change (host invalidates / finishes the edit).
    on_change: Option<Rc<dyn Fn()>>,
}

impl InlineAi {
    pub fn new(sched: Rc<dyn Sched>) -> Rc<RefCell<InlineAi>> {
        Rc::new_cyclic(|me| {
            RefCell::new(InlineAi {
                cur: InlineState::default(),
                apply_mode: InlineApply::Answer,
                last_action: InlineAction::Ask,
                path: None,
                stash: HashMap::new(),
                generation: 0,
                run: None,
                sched,
                me: me.clone(),
                on_change: None,
            })
        })
    }

    pub fn set_on_change(&mut self, f: Rc<dyn Fn()>) {
        self.on_change = Some(f);
    }

    /// Note switch (`switchTo`): stash the old note's session, restore the new one's.
    pub fn switch_note(&mut self, path: Option<String>) {
        if let Some(old) = self.path.take() {
            self.stash.insert(old, self.cur.clone());
        }
        self.cur = path.as_ref().and_then(|p| self.stash.get(p).cloned()).unwrap_or_default();
        self.path = path;
    }

    /// `runAI(_:selection:)`: cancels the previous run; streams into the stash of the start note and
    /// into the visible state while that note is on screen.
    pub fn run(&mut self, agent: &Agent, action: InlineAction, selection: String, document: String, language: AppLanguage) {
        let Some(start) = self.path.clone() else { return };
        if let Some(r) = self.run.take() {
            r.handle.cancel();
        }
        self.generation += 1;
        let generation = self.generation;
        self.cur.result.clear();
        self.cur.error = false;
        self.cur.streaming = true;
        let mode = if action.is_answer() { InlineApply::Answer } else { InlineApply::Edit };
        self.apply_mode = mode;
        self.last_action = action;
        self.stash.insert(start.clone(), self.cur.clone());
        let prompt = std::mem::take(&mut self.cur.prompt);
        let pending: Arc<Mutex<Pending>> = Arc::default();
        let sink_pending = pending.clone();
        let hop: MainSender = self.sched.main_sender();
        let me = InlineHop::register(self.me.clone());
        let sink: sage_ai::EventSink = Arc::new(move |ev: AgentEvent| {
            let mut p = sink_pending.lock().unwrap_or_else(|e| e.into_inner());
            match ev {
                AgentEvent::TextDelta(t) => p.text.push_str(&t),
                AgentEvent::Done { .. } => p.end = Some(Ok(())),
                AgentEvent::Error(e) => p.end = Some(Err(e)),
                _ => return,
            }
            if !p.scheduled {
                p.scheduled = true;
                let me = me;
                hop(Box::new(move || InlineHop::deliver(me, generation)));
            }
        });
        let doc = InlineDoc { selection, document, prompt, path: start.clone(), language: Some(language) };
        let handle = agent.inline(action, doc, sink);
        self.run = Some(Run { generation, path: start, mode, handle, pending, last_drain: None, timer: None });
    }

    /// Drains coalesced deltas (main thread), at most every [`DELTA_INTERVAL`] while streaming.
    fn drain(&mut self, generation: u64) {
        let Some(run) = self.run.as_mut() else { return };
        if run.generation != generation {
            return;
        }
        let now = Instant::now();
        let ended = run.pending.lock().unwrap_or_else(|e| e.into_inner()).end.is_some();
        if !ended
            && let Some(last) = run.last_drain
        {
            let wait = DELTA_INTERVAL - now.duration_since(last).as_secs_f64();
            if wait > 0.0 {
                if run.timer.is_none() {
                    let me = self.me.clone();
                    run.timer = Some(self.sched.after(
                        wait,
                        Box::new(move || {
                            if let Some(me) = me.upgrade() {
                                if let Some(r) = me.borrow_mut().run.as_mut() {
                                    r.timer = None;
                                }
                                deliver_model(&me, generation);
                            }
                        }),
                    ));
                }
                return;
            }
        }
        run.last_drain = Some(now);
        let (text, end) = {
            let mut p = run.pending.lock().unwrap_or_else(|e| e.into_inner());
            p.scheduled = false;
            (std::mem::take(&mut p.text), p.end.take())
        };
        let path = run.path.clone();
        let mode = run.mode;
        let visible = self.path.as_deref() == Some(path.as_str());
        if !text.is_empty() {
            if let Some(st) = self.stash.get_mut(&path) {
                st.result.push_str(&text);
            }
            if visible {
                self.cur.result.push_str(&text);
            }
        }
        if let Some(end) = end {
            let failed = match end {
                Err(AgentError::Cancelled) => {
                    self.run = None;
                    return;
                }
                Err(_) => true,
                Ok(()) => {
                    let acc = self.stash.get(&path).map(|s| s.result.trim().is_empty()).unwrap_or(true);
                    acc && mode != InlineApply::Edit
                }
            };
            if let Some(st) = self.stash.get_mut(&path) {
                st.streaming = false;
                st.error = failed;
            }
            if visible {
                self.cur.error = failed;
                self.cur.streaming = false;
            }
            self.run = None;
        }
    }

    /// `dismissAI()`: cancel, drop this note's stash, close the bar.
    pub fn dismiss(&mut self) {
        if let Some(r) = self.run.take() {
            r.handle.cancel();
        }
        if let Some(p) = &self.path {
            self.stash.remove(p);
        }
        self.cur = InlineState::default();
    }

    /// `cancelInFlightAI()` (editor torn down / vault switch).
    pub fn cancel_in_flight(&mut self) {
        if let Some(r) = self.run.take() {
            r.handle.cancel();
        }
    }

    /// Drop every stash (vault switch).
    pub fn reset(&mut self) {
        self.cancel_in_flight();
        self.stash.clear();
        self.cur = InlineState::default();
        self.path = None;
    }

    pub fn is_running(&self) -> bool {
        self.run.is_some()
    }
}

/// Main-thread registry so a Send closure can reach the `Rc<RefCell<InlineAi>>` by id.
struct InlineHop;

thread_local! {
    static MODELS: RefCell<HashMap<u64, Weak<RefCell<InlineAi>>>> = RefCell::new(HashMap::new());
}
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl InlineHop {
    fn register(w: Weak<RefCell<InlineAi>>) -> u64 {
        let ptr = w.as_ptr() as usize;
        MODELS.with(|m| {
            let mut m = m.borrow_mut();
            m.retain(|_, v| v.strong_count() > 0);
            if let Some((id, _)) = m.iter().find(|(_, v)| v.as_ptr() as usize == ptr) {
                return *id;
            }
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            m.insert(id, w);
            id
        })
    }

    fn deliver(id: u64, generation: u64) {
        let model = MODELS.with(|m| m.borrow().get(&id).and_then(Weak::upgrade));
        if let Some(model) = model {
            deliver_model(&model, generation);
        }
    }
}

/// Drains on main, then calls the change callback with the model NOT borrowed (the host reads it).
fn deliver_model(model: &Rc<RefCell<InlineAi>>, generation: u64) {
    let cb = {
        let mut m = model.borrow_mut();
        m.drain(generation);
        m.on_change.clone()
    };
    if let Some(cb) = cb {
        cb();
    }
}

#[cfg(test)]
mod tests {
    //! `EditorViewModelTests.swift` inline cases (runAI accumulate / empty / registry / interrupt)
    //! + `EditorView` submit rules, on `Agent::inline` with a scripted `FakeProvider`.
    use super::*;
    use crate::ui::editor::io::ManualSched;
    use sage_ai::{AgentConfig, FakeProvider, FakeStep, StaticProviders};
    use std::time::Duration;

    fn agent(steps: Vec<FakeStep>, delay: Option<Duration>) -> (Agent, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FakeProvider::cloud(steps);
        if let Some(d) = delay {
            p = p.with_delay(d);
        }
        let a = Agent::new(AgentConfig::new(dir.path()), sage_tools::ToolRegistry::standard(), StaticProviders::new(Arc::new(p)));
        (a, dir)
    }

    fn settle_until(sched: &ManualSched, m: &Rc<RefCell<InlineAi>>) {
        for _ in 0..500 {
            sched.run_main();
            sched.advance(DELTA_INTERVAL);
            if !m.borrow().is_running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("inline run did not finish");
    }

    #[test]
    fn run_accumulates_result() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("note.md".into()));
        let (a, _d) = agent(vec![FakeStep::text("Hello")], None);
        m.borrow_mut().run(&a, InlineAction::Ask, String::new(), "doc".into(), AppLanguage::Ru);
        assert!(m.borrow().cur.streaming);
        settle_until(&sched, &m);
        let m = m.borrow();
        assert_eq!(m.cur.result, "Hello");
        assert!(!m.cur.error);
        assert!(!m.cur.streaming);
    }

    #[test]
    fn empty_answer_sets_error() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("note.md".into()));
        let (a, _d) = agent(vec![FakeStep::text("")], None);
        m.borrow_mut().run(&a, InlineAction::Ask, String::new(), "doc".into(), AppLanguage::Ru);
        settle_until(&sched, &m);
        assert!(m.borrow().cur.error);
    }

    #[test]
    fn empty_edit_result_is_not_an_error() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("note.md".into()));
        let (a, _d) = agent(vec![FakeStep::text("")], None);
        m.borrow_mut().run(&a, InlineAction::Transform, "sel".into(), "doc".into(), AppLanguage::Ru);
        settle_until(&sched, &m);
        assert!(!m.borrow().cur.error);
        assert_eq!(m.borrow().apply_mode, InlineApply::Edit);
    }

    #[test]
    fn generation_survives_note_switch_in_the_stash() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("a.md".into()));
        let (a, _d) = agent(vec![FakeStep::text("answer for a")], Some(Duration::from_millis(20)));
        m.borrow_mut().run(&a, InlineAction::Ask, String::new(), "doc".into(), AppLanguage::Ru);
        m.borrow_mut().switch_note(Some("b.md".into()));
        assert_eq!(m.borrow().cur, InlineState::default());
        settle_until(&sched, &m);
        assert_eq!(m.borrow().cur.result, "", "b.md shows nothing of a's run");
        m.borrow_mut().switch_note(Some("a.md".into()));
        assert_eq!(m.borrow().cur.result, "answer for a");
        assert!(!m.borrow().cur.streaming);
    }

    /// Interrupting with a new question mid-stream: the old run is cancelled silently, the new one
    /// finishes without error and without the old text.
    #[test]
    fn interrupt_does_not_error() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("note.md".into()));
        let (a, _d) = agent(vec![FakeStep::text("old old old old"), FakeStep::text("abcde")], Some(Duration::from_millis(20)));
        m.borrow_mut().run(&a, InlineAction::Ask, String::new(), "doc".into(), AppLanguage::Ru);
        std::thread::sleep(Duration::from_millis(5));
        sched.run_main();
        m.borrow_mut().run(&a, InlineAction::Ask, String::new(), "doc".into(), AppLanguage::Ru);
        settle_until(&sched, &m);
        let m = m.borrow();
        assert!(!m.cur.error, "interrupt must not surface an error");
        assert_eq!(m.cur.result, "abcde");
    }

    #[test]
    fn dismiss_clears_and_drops_stash() {
        let sched = ManualSched::new();
        let m = InlineAi::new(sched.clone());
        m.borrow_mut().switch_note(Some("a.md".into()));
        m.borrow_mut().cur = InlineState { bar_open: true, prompt: "q".into(), result: "r".into(), streaming: false, error: false };
        m.borrow_mut().switch_note(Some("b.md".into()));
        m.borrow_mut().switch_note(Some("a.md".into()));
        assert!(m.borrow().cur.bar_open);
        m.borrow_mut().dismiss();
        m.borrow_mut().switch_note(Some("b.md".into()));
        m.borrow_mut().switch_note(Some("a.md".into()));
        assert_eq!(m.borrow().cur, InlineState::default());
    }

    #[test]
    fn submit_rules() {
        assert_eq!(decide_submit("   ", true), Submit::Nothing);
        assert_eq!(decide_submit("удали", true), Submit::DeleteSelection);
        assert_eq!(decide_submit("удали", false), Submit::Run(InlineAction::Transform));
        assert_eq!(decide_submit("перефразируй", true), Submit::Run(InlineAction::Transform));
        assert_eq!(decide_submit("что это?", true), Submit::Run(InlineAction::Ask));
        assert_eq!(decide_submit("удали файл План", false), Submit::Run(InlineAction::Ask));
        assert_eq!(decide_submit("rename the note", false), Submit::Run(InlineAction::Ask));
        assert_eq!(loading_label(InlineAction::Summary), LoadingLabel::Summarizing);
    }
}
