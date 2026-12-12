//! Editor screen (`EditorFeature`, owner SageEditor / W15; ARCHITECTURE §6.12, spec 05 §5.1).
//!
//! ONE CodeMirror web view per window, created once (pre-warm, off the render path) and reused for
//! every note, chat round-trip and Settings visit; notes are switched with the epoch protocol.
//! API: `crates/sage-app/src/ui/editor/API.md`.

pub mod bridge;
mod host;
pub mod image_scheme;
pub mod inline_ai;
pub mod io;
pub mod link_insert;
pub mod outline;
pub mod session;
#[cfg(test)]
mod session_tests;
pub mod preview;
mod view;

pub use bridge::{DocAction, EditorBridge, JsMessage, JsTarget};
pub use host::{EditorCallbacks, EditorDeps, EditorHost, SwitchStats, editor_index_path, strings_json, theme_json};
pub use io::{AppSched, FlushOutcome, NoteStore, Sched};
pub use outline::Outline;
pub use session::{EditorSession, SessionEvent};
pub use view::outline_toggle_button;
