//! Agent runtime (specs/02 Part C, specs/06, ARCHITECTURE §6.9/§6.15): one provider-agnostic loop over
//! the internal MCP tool layer (`sage-tools`) for every engine — local (kit-llm, feature `local`),
//! DeepSeek / GLM (kit-cloud) and the scripted [`FakeProvider`]; chat sessions
//! (one file per chat + the 1.x `chats.json` import); inline editor actions; AITaskRegistry feed.
//! API reference: `API.md`.

pub mod agent;
pub mod engine;
pub mod error;
pub mod events;
mod grounded;
pub mod history;
mod linkfix;
mod command;
mod literal;
pub mod prompt;
pub mod provider;
pub mod models;
pub mod route;
pub mod sanitize;
pub mod sessions;
pub mod tokens;
mod transfer;
mod turn;

pub use agent::{
    Agent, AgentConfig, ContextUsage, EventSink, InlineDoc, NoteInsert, TaskEvent, TurnHandle, TurnOutcome, UserInput,
    WorkspaceState, note_title,
};
pub use engine::{AiEngine, EngineRef};
pub use error::{AgentError, ErrorAction};
pub use events::{AgentEvent, MessageDelta, MessageFolder};
pub use prompt::InlineAction;
pub use provider::{
    Caps, ChatMsg, CloudChatProvider, EngineProviders, FakeProvider, FakeStep, Finish, FinishReason, MsgRole, Provider,
    ProviderEvent, ProviderRequest,
    ProviderScript, ProviderSource, StaticProviders, ToolCall, ToolChoice, ToolDef, Usage,
};
pub use sessions::{
    Attachment, ChangeState, ConfirmState, ImportReport, Mention, Message, MessageId, Part, Role, Session, SessionHit,
    SessionId, SessionMeta, SessionStore, StepDetail, StepStatus, StoreError, StoreEvent, TurnStats,
};

/// Listener registration; dropping it unsubscribes.
pub struct Subscription(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Subscription {
    pub fn new(unsubscribe: impl FnOnce() + Send + Sync + 'static) -> Subscription {
        Subscription(Some(Box::new(unsubscribe)))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}
