//! Live QA of Sage (owner: SageQA, W20): the kit-qa configuration and Sage's own QA verbs. The shell
//! half is `rust/scripts/live-qa.sh` / `mem-bench.sh` on kit's `scripts/lib/`; generic verbs (click,
//! fill, key, resize, snap, heartbeat, assert-text, …) come from `kit_qa::verbs`.
//!
//! Wiring (SageShell): `main` installs [`QA_CONFIG`] right after the identity, then
//! `kit_qa::hooks::require_test_home()`; once the main window exists lifecycle calls
//! `kit_qa::script::start_actions(Targets { window, host, status_menu, app: qa::qa_app(model) })`.
//!
//! Sage verbs (paths are vault-relative; `@first` / `@note<n>` = the n-th note of the tree in DFS
//! order, `@first-folder`, `@root`, `@selected`, `@renaming` = the tree row up for inline rename):
//! * `route:<editor|chat|settings|search>`, `assert-route:<editor|chat|settings|search|onboarding|whats-new>`
//! * `first-frame` — time from main to the first render (ms, total and phases).
//! * `open:<note>`, `select-folder:<folder>` (chat scope follows the selection), `chat-new`,
//!   `open-chat:<note|folder|@root>` (the row ✦ chat of that note/folder; `@root` = the vault chat)
//! * `tree:new-note:<folder>`, `tree:new-folder:<folder>` (complete once the new node is selected for
//!   its inline rename; detail = its path), `tree:rename:<path>=<name>`, `tree:move:<path>=<folder>`
//!   (the shell's move: the open note and chats inside follow it; completes when it landed),
//!   `tree:delete:<path>` (the confirm request), `confirm-delete`, `cancel-delete`, `assert-delete-pending`
//! * `assert-file:<path>[~<wild>]`, `assert-no-file:<path>`, `external-write:<path>=<text>` (another
//!   app writing the note: atomic replace by a child process) — file I/O on a worker, never on the main thread
//! * `deeplink:<url>` (the `open_urls` path: validate + resolve off the main thread, then open)
//! * `engine:<local|deepseek|glm>` (EngineStore::select, the switcher's path), `assert-engine:<id>`
//! * `wait:idle` (no running AI task, no pending delete, no rename/move in flight, tree in sync)
//! * editor (`EditorPort`): `assert-editor-ready` (the selected note is loaded in a ready web view),
//!   `editor-insert:<text>` (at the caret, like typing; saved through the normal debounce),
//!   `assert-editor-text:<text>` / `assert-editor-text:~<wild>` (Rust's copy of the text: it trails
//!   typing by the JS debounce, use `until:`)
//! * chat (`ChatPort`, the visible chat): `chat-send:<text>` (the composer ↩ path), `wait:chat-idle`,
//!   `assert-chat:<idle|running|error>` (idle = finished without an error), `assert-last-tool:<wild>`
//!   (tool of the last step of the last answer)
//! * `wait:model-loaded` — the selected local model is resident in the app's `ModelHost`; the first
//!   poll starts loading it on a worker (what the first local turn would do).
//!
//! Results name paths and sizes, never note text.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use kit_qa::script::{Targets, defer};
use kit_qa::{DoneFn, QaApp, QaConfig, StepResult};
use sage_core::chat_model::ChatContext;
use sage_core::sidebar_prefs::AppView;
use sage_vault::{NodeKind, RelPath};

use crate::model::{AppModel, SettingsTab};

/// `SAGE_*` test hooks: `SAGE_DEV_ACTIONS`, `SAGE_QA_RESULTS`, `SAGE_NO_PROMPTS`, … (kit-qa) plus
/// `SAGE_QA=1` (live QA run: no status item, ARCHITECTURE §4). Any hook against the real home exits.
pub static QA_CONFIG: QaConfig = QaConfig { env_prefix: "SAGE", extra_hooks: &["SAGE_QA"], always_concealed: &[] };

/// Sage's verbs for the kit-qa step runner.
pub fn qa_app(model: Rc<AppModel>) -> Box<dyn QaApp> {
    Box::new(SageQa::new(model))
}

/// Sage's QA verbs; the methods are the [`QaApp`] entry points without kit-qa's window targets
/// (offscreen tests drive them directly).
pub struct SageQa {
    model: Rc<AppModel>,
    /// `wait:model-loaded` started the load.
    loading: Cell<bool>,
}

/// Runs `f` on a worker and hands its result to `done` on the main thread (polled every 50 ms).
fn on_worker(done: DoneFn, f: impl FnOnce() -> StepResult + Send + 'static) {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("sage-qa-io".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("spawn qa worker");
    poll_result(Rc::new(RefCell::new(Some((rx, done)))));
}

type Pending = Rc<RefCell<Option<(Receiver<StepResult>, DoneFn)>>>;

fn poll_result(slot: Pending) {
    let ready = match slot.borrow().as_ref().map(|(rx, _)| rx.try_recv()) {
        Some(Ok(r)) => Some(r),
        Some(Err(TryRecvError::Disconnected)) => Some(Err("QA worker died".into())),
        Some(Err(TryRecvError::Empty)) | None => None,
    };
    match ready {
        Some(r) => {
            if let Some((_, done)) = slot.borrow_mut().take() {
                done(r);
            }
        }
        None => {
            if slot.borrow().is_some() {
                let s = slot.clone();
                defer(0.05, move || poll_result(s.clone()));
            }
        }
    }
}

/// Polls `check` on the main thread every 50 ms until it yields a result or `timeout` passes.
fn poll_main(done: DoneFn, timeout: Duration, check: impl Fn() -> Option<StepResult> + 'static) {
    let start = Instant::now();
    let state: Rc<RefCell<Option<DoneFn>>> = Rc::new(RefCell::new(Some(done)));
    let check: Rc<dyn Fn() -> Option<StepResult>> = Rc::new(check);
    fn tick(state: Rc<RefCell<Option<DoneFn>>>, check: Rc<dyn Fn() -> Option<StepResult>>, start: Instant, timeout: Duration) {
        let r = check().or_else(|| (start.elapsed() > timeout).then(|| Err(format!("timed out after {:.1} s", timeout.as_secs_f64()))));
        match r {
            Some(r) => {
                if let Some(done) = state.borrow_mut().take() {
                    done(r);
                }
            }
            None => {
                let (s, c) = (state.clone(), check.clone());
                defer(0.05, move || tick(s.clone(), c.clone(), start, timeout));
            }
        }
    }
    tick(state, check, start, timeout);
}

/// `*`/`?`/`#` wildcard match, case-insensitive (kit-qa's text matching).
fn matches(pat: &str, s: &str) -> bool {
    kit_qa::verbs::wild(pat, s)
}



impl SageQa {
    pub fn new(model: Rc<AppModel>) -> SageQa {
        SageQa { model, loading: Cell::new(false) }
    }

    /// The selected note is loaded in a ready editor (detail: its path).
    fn editor_ready(&self) -> StepResult {
        let e = self.model.editor().ok_or("no editor installed")?;
        let sel = self.model.router.selected.get().ok_or("no note is open")?;
        if !e.is_ready() {
            return Err("the editor web view is not ready".into());
        }
        match e.loaded() {
            Some(p) if p == sel => Ok(format!("editor ready: {p}")),
            Some(p) => Err(format!("the editor still shows {p}, {sel} is selected")),
            None => Err(format!("{sel} is still loading")),
        }
    }

    fn chat_turn(&self) -> Result<crate::model::ChatTurn, String> {
        Ok(self.model.chat().ok_or("no chat panel installed")?.turn())
    }

    /// The selected local model is resident; the first call starts loading it on a worker.
    fn model_loaded(&self) -> bool {
        let (Some(host), Some(engines)) = (self.model.services.model_host.clone(), self.model.services.engines.clone()) else {
            return false;
        };
        if host.loaded().is_some() {
            return true;
        }
        if !self.loading.replace(true) {
            std::thread::Builder::new()
                .name("sage-qa-load".into())
                .spawn(move || {
                    use sage_ai::engine::{EngineResolver, ResolvedEngine};
                    let log = kit_platform::log::Logger::new("qa");
                    // The spec the local provider loads: its first turn then finds the model resident.
                    match engines.resolve_local() {
                        Ok(ResolvedEngine::Local { spec, dir }) => {
                            if let Err(e) = host.ensure_loaded(&kit_llm::ModelSpec { id: spec.id.to_string(), dir }) {
                                log.error(&format!("model-loaded: {e}"));
                            }
                        }
                        Ok(_) => log.error("model-loaded: not a local engine"),
                        Err(e) => log.error(&format!("model-loaded: {e}")),
                    }
                })
                .expect("spawn qa load");
        }
        false
    }

    /// `@first`, `@note<n>`, `@first-folder`, `@root`, `@selected`, `@renaming` or a literal vault-relative path.
    fn resolve(&self, spec: &str) -> Result<RelPath, String> {
        let snap = self.model.tree.get();
        let nth = |kind: NodeKind, n: usize| {
            snap.subtree(snap.root)
                .filter(|node| node.kind == kind && !node.path.is_root())
                .nth(n)
                .map(|node| node.path.clone())
                .ok_or_else(|| format!("{spec}: the tree has no such {kind:?}"))
        };
        match spec {
            "@root" | "" => Ok(RelPath::root()),
            "@first" => nth(NodeKind::Note, 0),
            "@first-folder" => nth(NodeKind::Folder, 0),
            "@selected" => self.model.router.selected.get().ok_or_else(|| "nothing is selected".to_string()),
            "@renaming" => self.model.sidebar.renaming.get().ok_or_else(|| "no tree row is up for inline rename".to_string()),
            s if s.starts_with("@note") => nth(NodeKind::Note, s["@note".len()..].parse().map_err(|_| format!("bad {s}"))?),
            s => RelPath::new(s).map_err(|e| format!("{s}: {e}")),
        }
    }

    fn abs(&self, spec: &str) -> Result<PathBuf, String> {
        let p = self.resolve(spec)?;
        self.model.abs_of(&p).ok_or_else(|| "no vault is open".to_string())
    }

    fn route_name(&self) -> &'static str {
        if !self.model.onboarded.get() {
            return "onboarding";
        }
        if self.model.replaying_showcase.get() || self.model.whats_new.with(Option::is_some) {
            return "whats-new";
        }
        if self.model.router.search_open.get() {
            return "search";
        }
        match self.model.router.view.get() {
            AppView::Editor => "editor",
            AppView::Chat => "chat",
            AppView::Settings => "settings",
        }
    }

    fn idle(&self) -> bool {
        let tasks_idle = self.model.tasks.with(|t| t.entries().values().all(|e| e.phase != sage_core::tasks::AITaskPhase::Running));
        let tree_synced = self.model.binding().is_none_or(|b| b.vault.snapshot().generation <= self.model.tree.with(|t| t.generation));
        tasks_idle && tree_synced && self.model.pending_delete.with(Option::is_none) && !self.model.has_moves_in_flight()
    }

    /// New note/folder: done once a node other than the previously selected one is up for inline rename.
    fn create(&self, folder: bool, arg: &str, done: DoneFn) {
        let dir = match self.resolve(arg) {
            Ok(p) if p.is_root() => None,
            Ok(p) => Some(p),
            Err(e) => return done(Err(e)),
        };
        let before = self.model.sidebar.renaming.get();
        if folder {
            self.model.create_folder(dir);
        } else {
            self.model.create_note(dir);
        }
        let m = self.model.clone();
        poll_main(done, Duration::from_secs(10), move || {
            let now = m.sidebar.renaming.get();
            (now.is_some() && now != before).then(|| Ok(now.map(|p| p.to_string()).unwrap_or_default()))
        });
    }

    /// Synchronous verbs (`QaApp::exec`); `None` = not a Sage verb.
    pub fn exec_verb(&self, verb: &str, arg: &str) -> Option<StepResult> {
        let m = &self.model;
        Some(match verb {
            "first-frame" => crate::lifecycle::app().ok_or_else(|| "no app".to_string()).map(|app| {
                let [platform, services, wiring, window, render] = app.first_frame.map(|d| d.as_secs_f64() * 1e3);
                let total = platform + services + wiring + window + render;
                format!("total={total:.2} platform={platform:.2} services={services:.2} wiring={wiring:.2} window={window:.2} render={render:.2} ms")
            }),
            "route" => match arg {
                "editor" => {
                    m.go(AppView::Editor);
                    Ok("editor".into())
                }
                "chat" => {
                    m.go(AppView::Chat);
                    Ok("chat".into())
                }
                "settings" => {
                    m.open_settings(SettingsTab::General);
                    Ok("settings".into())
                }
                "search" => {
                    m.open_search();
                    Ok("search".into())
                }
                other => Err(format!("route {other:?}: not a routable view (onboarding/What's New follow app state)")),
            },
            "assert-route" => {
                let now = self.route_name();
                if now == arg { Ok(now.into()) } else { Err(format!("route is {now}, expected {arg}")) }
            }
            "open" => self.resolve(arg).map(|p| {
                m.open_note(&p);
                format!("opened {p}")
            }),
            "select-folder" => self.resolve(arg).map(|p| {
                if p.is_root() {
                    m.select(None);
                } else {
                    m.select(Some(p.clone()));
                }
                format!("selected {}", if p.is_root() { "the vault root".to_string() } else { p.to_string() })
            }),
            "engine" => match (sage_ai::AiEngine::from_id(arg), m.services.engines.as_ref()) {
                (Some(e), Some(store)) => {
                    store.select(e);
                    let s = store.snapshot();
                    if s.selected == e { Ok(format!("engine {arg} (effective {:?})", s.effective)) } else { Err(format!("engine is still {:?}", s.selected)) }
                }
                (None, _) => Err(format!("unknown engine {arg:?} (local|deepseek|glm)")),
                (_, None) => Err("no engine store".into()),
            },
            "assert-engine" => match m.services.engines.as_ref() {
                Some(store) => {
                    let s = store.snapshot();
                    if s.selected.id() == arg { Ok(format!("{arg}, local model {} installed={}", s.local.model_id, s.local.installed)) } else { Err(format!("engine is {}", s.selected.id())) }
                }
                None => Err("no engine store".into()),
            },
            "chat-new" => match m.chat() {
                Some(c) => {
                    c.new_chat();
                    Ok("new chat".into())
                }
                None => Err("no chat panel installed".into()),
            },
            "tree" => {
                let (op, rest) = arg.split_once(':').unwrap_or((arg, ""));
                match op {
                    "rename" => {
                        let Some((path, name)) = rest.split_once('=') else { return Some(Err("tree:rename:<path>=<name>".into())) };
                        self.resolve(path).map(|p| {
                            m.rename(&p, name);
                            format!("rename {p} → {name}")
                        })
                    }
                    "delete" => self.resolve(rest).map(|p| {
                        m.request_delete(&p);
                        format!("delete requested for {p}")
                    }),
                    _ => return None,
                }
            }
            "assert-delete-pending" => {
                let pending = m.pending_delete.get().ok_or_else(|| "no delete pending".to_string());
                pending.and_then(|req| {
                    if let Some(app) = crate::lifecycle::app() {
                        app.check_qa_delete()?;
                    }
                    Ok(format!("pending: {}", req.name))
                })
            }
            // Exercise the same NSAlert and completion handler without ever
            // ordering a system sheet in a hidden QA launch. Model-only
            // interaction tests do not start a lifecycle or install hooks.
            "confirm-delete" | "cancel-delete" => {
                if m.pending_delete.with(Option::is_none) {
                    return Some(Err("no delete pending".into()));
                }
                let confirm = verb == "confirm-delete";
                if let Some(app) = crate::lifecycle::app() {
                    if let Err(e) = app.answer_qa_delete(confirm) {
                        return Some(Err(e));
                    }
                } else if confirm {
                    m.confirm_delete();
                } else {
                    m.cancel_delete();
                }
                Ok(if confirm { "confirmed" } else { "cancelled" }.into())
            }
            "open-chat" => self.resolve(arg).and_then(|p| {
                if p.is_root() {
                    m.open_chat(ChatContext::Vault);
                    return Ok("vault chat".into());
                }
                if m.tree.with(|t| t.find(&p).is_none()) {
                    return Err(format!("{p}: not in the tree"));
                }
                m.ask_about(&p);
                Ok(format!("chat of {p}"))
            }),
            "assert-editor-ready" => self.editor_ready(),
            "editor-insert" => self.editor_ready().and_then(|p| {
                m.editor().ok_or("no editor installed")?.insert_text(arg);
                Ok(format!("inserted {} chars into {}", arg.chars().count(), p.trim_start_matches("editor ready: ")))
            }),
            "assert-editor-text" => {
                let text = m.editor().and_then(|e| e.text());
                match text {
                    None => Err("no note is loaded in the editor".into()),
                    Some(t) => {
                        let ok = match arg.strip_prefix('~') {
                            Some(w) => matches(w, &t),
                            None => t == arg,
                        };
                        if ok {
                            Ok(format!("editor text matches ({} chars)", t.chars().count()))
                        } else {
                            Err(format!("editor text ({} chars) does not match the expectation", t.chars().count()))
                        }
                    }
                }
            }
            "chat-send" => match m.chat() {
                Some(c) => {
                    let before = c.turn().messages;
                    c.send_text(arg.to_string());
                    let after = c.turn();
                    if after.messages > before || after.running {
                        Ok(format!("sent {} chars", arg.chars().count()))
                    } else {
                        Err("the chat did not take the message (no vault, a turn still running, or empty)".into())
                    }
                }
                None => Err("no chat panel installed".into()),
            },
            "assert-chat" => self.chat_turn().and_then(|t| {
                let state = format!("running {} · error {:?} · {} messages", t.running, t.error, t.messages);
                let ok = match arg {
                    "idle" => !t.running && t.error.is_none() && t.messages > 0,
                    "running" => t.running,
                    "error" => !t.running && t.error.is_some(),
                    other => return Err(format!("assert-chat:{other}: expected idle|running|error")),
                };
                if ok { Ok(state) } else { Err(format!("chat is not {arg}: {state}")) }
            }),
            "assert-last-tool" => self.chat_turn().and_then(|t| match t.last_tool {
                Some(tool) if matches(arg, &tool) => Ok(format!("last tool {tool}")),
                Some(tool) => Err(format!("last tool is {tool}, expected {arg}")),
                None => Err("the last answer called no tool".into()),
            }),
            _ => return None,
        })
    }

    /// Multi-turn verbs (`QaApp::start_async`); `false` = not one of them. `done` runs exactly once.
    pub fn start_verb(&self, verb: &str, arg: &str, done: DoneFn) -> bool {
        match verb {
            "tree" => {
                let (op, rest) = arg.split_once(':').unwrap_or((arg, ""));
                match op {
                    "new-note" => self.create(false, rest, done),
                    "new-folder" => self.create(true, rest, done),
                    "move" => {
                        let Some((path, dir)) = rest.split_once('=') else {
                            done(Err("tree:move:<path>=<folder>".into()));
                            return true;
                        };
                        let (p, d) = match (self.resolve(path), self.resolve(dir)) {
                            (Ok(p), Ok(d)) => (p, d),
                            (Err(e), _) | (_, Err(e)) => {
                                done(Err(e));
                                return true;
                            }
                        };
                        let to = match d.join(p.name()) {
                            Ok(t) => t,
                            Err(e) => {
                                done(Err(format!("move {p}: {e}")));
                                return true;
                            }
                        };
                        // The shell's move (flush, worker, then the open note / chats follow it).
                        self.model.move_item(&p, &d);
                        let m = self.model.clone();
                        poll_main(done, Duration::from_secs(10), move || {
                            if m.is_moving(&p) {
                                return None;
                            }
                            Some(if m.tree.with(|t| t.find(&to).is_some()) {
                                Ok(format!("moved {p} → {to}"))
                            } else {
                                Err(format!("move {p} → {to} did not land (see the shell log)"))
                            })
                        });
                    }
                    _ => return false,
                }
                true
            }
            "assert-file" | "assert-no-file" => {
                let (path, pat) = match arg.split_once('~') {
                    Some((p, w)) => (p, Some(w.to_string())),
                    None => (arg, None),
                };
                let abs = match self.abs(path) {
                    Ok(a) => a,
                    Err(e) => {
                        done(Err(e));
                        return true;
                    }
                };
                let want = verb == "assert-file";
                on_worker(done, move || match (std::fs::read_to_string(&abs), want) {
                    (Ok(text), true) => match pat {
                        Some(w) if !matches(&w, &text) => Err(format!("{} does not match {w:?} ({} bytes)", abs.display(), text.len())),
                        _ => Ok(format!("{} ({} bytes)", abs.display(), text.len())),
                    },
                    (Err(_), true) if abs.is_dir() => Ok(format!("{} (folder)", abs.display())),
                    (Err(e), true) => Err(format!("{}: {e}", abs.display())),
                    (_, false) if abs.exists() => Err(format!("{} exists", abs.display())),
                    (_, false) => Ok(format!("{} absent", abs.display())),
                });
                true
            }
            "external-write" => {
                let Some((path, text)) = arg.split_once('=') else {
                    done(Err("external-write:<path>=<text>".into()));
                    return true;
                };
                let abs = match self.abs(path) {
                    Ok(a) => a,
                    Err(e) => {
                        done(Err(e));
                        return true;
                    }
                };
                let text = text.to_string();
                on_worker(done, move || {
                    // Like another editor's atomic save (sibling temp file, then rename over) — from a
                    // child process: the vault watcher's FSEvents stream has IgnoreSelf, so a write by
                    // this process would never reach it.
                    use std::io::Write as _;
                    let tmp = abs.with_extension("md.qa-external");
                    let fail = |e: String| format!("{}: {e}", abs.display());
                    let mut child = std::process::Command::new("/bin/sh")
                        .args(["-c", r#"cat > "$1" && mv -f "$1" "$2""#, "sh"])
                        .arg(&tmp)
                        .arg(&abs)
                        .stdin(std::process::Stdio::piped())
                        .spawn()
                        .map_err(|e| fail(e.to_string()))?;
                    child.stdin.take().ok_or_else(|| fail("no stdin".into()))?.write_all(text.as_bytes()).map_err(|e| fail(e.to_string()))?;
                    let status = child.wait().map_err(|e| fail(e.to_string()))?;
                    if !status.success() {
                        return Err(fail(format!("writer exited with {status}")));
                    }
                    Ok(format!("{} replaced by another process ({} bytes)", abs.display(), text.len()))
                });
                true
            }
            "deeplink" => {
                let scheme = crate::flavor::FLAVOR.url_scheme;
                let Some(link) = crate::deeplink::parse(arg, scheme) else {
                    done(Err(format!("not a {scheme}://open link: {arg}")));
                    return true;
                };
                let root = self.model.vault_root.get();
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(crate::deeplink::resolve(&link, root.as_deref()));
                });
                let m = self.model.clone();
                let rx = Rc::new(RefCell::new(Some(rx)));
                poll_main(done, Duration::from_secs(10), move || {
                    let got = rx.borrow().as_ref().map(Receiver::try_recv)?;
                    match got {
                        Err(TryRecvError::Empty) => None,
                        Err(TryRecvError::Disconnected) | Ok(None) => Some(Err("link rejected (no such file)".into())),
                        Ok(Some(crate::deeplink::Action::OpenInVault(file))) => {
                            m.open_external(file.clone(), None);
                            Some(Ok(format!("open in vault: {}", file.display())))
                        }
                        Ok(Some(crate::deeplink::Action::SwitchVault { file, root })) => {
                            m.open_external(file.clone(), Some(root.clone()));
                            Some(Ok(format!("switch vault to {} and open {}", root.display(), file.display())))
                        }
                    }
                });
                true
            }
            _ => false,
        }
    }

    /// `wait:<condition>` (`QaApp::wait`).
    pub fn wait_until(&self, condition: &str) -> Option<bool> {
        match condition {
            "idle" => Some(self.idle()),
            "chat-idle" => Some(self.model.chat().is_none_or(|c| !c.turn().running)),
            "model-loaded" => Some(self.model_loaded()),
            _ => None,
        }
    }

    /// One-line state for `dump:` (`QaApp::describe`).
    pub fn state_line(&self) -> String {
        format!(
            "route {} · selected {} · onboarded {}",
            self.route_name(),
            self.model.router.selected.get().map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
            self.model.onboarded.get()
        )
    }
}

impl QaApp for SageQa {
    fn exec(&self, _t: &Rc<Targets>, verb: &str, arg: &str) -> Option<StepResult> {
        self.exec_verb(verb, arg)
    }
    fn start_async(&self, _t: &Rc<Targets>, verb: &str, arg: &str, done: DoneFn) -> bool {
        self.start_verb(verb, arg, done)
    }
    fn wait(&self, condition: &str) -> Option<bool> {
        self.wait_until(condition)
    }
    fn describe(&self) -> String {
        self.state_line()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn env_prefix_matches_the_scripts() {
        // scripts/lib/sage.sh: APP_ENV_PREFIX="SAGE" (kit live-qa.sh derives SAGE_DEV_ACTIONS etc.).
        let lib = include_str!("../../../scripts/lib/sage.sh");
        assert!(lib.contains(&format!("APP_ENV_PREFIX=\"{}\"", super::QA_CONFIG.env_prefix)));
        assert_eq!(super::QA_CONFIG.env("DEV_ACTIONS"), "SAGE_DEV_ACTIONS");
        assert!(super::QA_CONFIG.extra_hooks.contains(&"SAGE_QA"));
    }
}
