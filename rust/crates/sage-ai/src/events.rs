//! Agent events (ARCHITECTURE §6.9) and their fold into message parts (§6.15): the runtime folds its
//! own events into the answer it persists, and the chat panel folds the same stream off main into
//! `MessageDelta`s (≤ 1 ms per delta, coalesced to ≤ 30 Hz by the panel).

use std::time::Instant;

use sage_tools::{ChangeRecord, Chip, PendingOp, TurnId};
use serde_json::Value;

use crate::engine::EngineRef;
use crate::error::AgentError;
use crate::sessions::{ChangeState, ConfirmState, Message, MessageId, Part, StepDetail, StepStatus, TurnStats};

#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// Emitted synchronously by `send` (same frame as Enter): show the «Думаю…» row.
    Thinking,
    ReasoningDelta(String),
    /// Sanitized visible text.
    TextDelta(String),
    /// `prerun` = executed by the runtime before the model call (attachments, pre-routing).
    ToolStarted { call_id: String, tool: String, chip: Chip, args: Value, prerun: bool },
    ToolFinished { call_id: String, chip: Chip, change: Option<ChangeRecord>, error: Option<String>, result: Option<Value>, cached: bool },
    ConfirmRequired { id: String, op: PendingOp },
    ConfirmResolved { id: String, approved: bool },
    /// Oldest turns were summarized (context ≥ 80 % or «/сжать»).
    Compacted { compacted: u32, text: String },
    Done { engine: EngineRef, turn: TurnId, changes: Vec<ChangeRecord>, stats: TurnStats, commit: Option<String> },
    Error(AgentError),
}

/// Which parts of a message changed (`MessageDelta`, §6.15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageDelta {
    pub id: MessageId,
    pub generation: u64,
    pub changed_parts: Vec<usize>,
}

/// Folds `AgentEvent`s into one assistant `Message`.
pub struct MessageFolder {
    msg: Message,
    generation: u64,
    reasoning_started: Option<Instant>,
}

/// Step results kept in the message are capped (cards show ≤ 50 entries; the model saw `model_text`).
const MAX_RESULT_ITEMS: usize = 50;

impl MessageFolder {
    pub fn new(msg: Message) -> Self {
        MessageFolder { msg, generation: 0, reasoning_started: None }
    }

    pub fn message(&self) -> &Message {
        &self.msg
    }

    pub fn message_mut(&mut self) -> &mut Message {
        &mut self.msg
    }

    pub fn into_message(self) -> Message {
        self.msg
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn apply(&mut self, ev: &AgentEvent) -> Option<MessageDelta> {
        let changed: Vec<usize> = match ev {
            AgentEvent::Thinking => return None,
            AgentEvent::ReasoningDelta(t) => {
                let now = Instant::now();
                let started = *self.reasoning_started.get_or_insert(now);
                let seconds = now.duration_since(started).as_secs_f32();
                match self.msg.parts.last_mut() {
                    Some(Part::Reasoning { text, seconds: s, done: false }) => {
                        text.push_str(t);
                        *s = seconds;
                    }
                    _ => self.msg.parts.push(Part::Reasoning { text: t.clone(), seconds, done: false }),
                }
                vec![self.msg.parts.len() - 1]
            }
            AgentEvent::TextDelta(t) => {
                if t.is_empty() {
                    return None;
                }
                let mut changed = self.close_reasoning();
                self.msg.text.push_str(t);
                match self.msg.parts.last_mut() {
                    Some(Part::Text { markdown }) => markdown.push_str(t),
                    _ => self.msg.parts.push(Part::Text { markdown: t.clone() }),
                }
                changed.push(self.msg.parts.len() - 1);
                changed
            }
            AgentEvent::ToolStarted { call_id, tool, chip, args, prerun } => {
                let mut changed = self.close_reasoning();
                self.msg.parts.push(Part::Step {
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    chip: chip.clone(),
                    status: StepStatus::Running,
                    summary: None,
                    detail: Some(StepDetail { args: args.clone(), result: None, error: None, cached: false, prerun: *prerun }),
                });
                changed.push(self.msg.parts.len() - 1);
                changed
            }
            AgentEvent::ToolFinished { call_id, chip, change, error, result, cached } => {
                let mut changed = Vec::new();
                if let Some(i) = self.step_index(call_id) {
                    if let Part::Step { chip: c, status, summary, detail, .. } = &mut self.msg.parts[i] {
                        *c = chip.clone();
                        *status = if error.is_some() { StepStatus::Failed } else { StepStatus::Done };
                        *summary = chip.summary.clone();
                        if let Some(d) = detail {
                            d.error = error.clone();
                            d.result = result.as_ref().map(cap_result);
                            d.cached = *cached;
                        }
                    }
                    changed.push(i);
                }
                if let Some(c) = change {
                    self.msg.parts.push(Part::Change { change: c.clone(), state: ChangeState::Applied });
                    changed.push(self.msg.parts.len() - 1);
                }
                changed
            }
            AgentEvent::ConfirmRequired { id, op } => {
                self.msg.parts.push(Part::Confirm { id: id.clone(), op: op.clone(), state: ConfirmState::Pending });
                vec![self.msg.parts.len() - 1]
            }
            AgentEvent::ConfirmResolved { id, approved } => {
                let i = self.msg.parts.iter().rposition(|p| matches!(p, Part::Confirm { id: x, .. } if x == id))?;
                if let Part::Confirm { state, .. } = &mut self.msg.parts[i] {
                    *state = if *approved { ConfirmState::Approved } else { ConfirmState::Cancelled };
                }
                vec![i]
            }
            AgentEvent::Compacted { compacted, text } => {
                // The marker opens the answer of the turn that triggered it.
                self.msg.parts.insert(0, Part::Summary { compacted: *compacted, text: text.clone() });
                (0..self.msg.parts.len()).collect()
            }
            AgentEvent::Done { engine, turn, stats, commit, .. } => {
                let mut changed = self.close_reasoning();
                self.msg.engine.get_or_insert_with(|| engine.clone());
                self.msg.turn = Some(turn.clone());
                self.msg.stats = Some(*stats);
                self.msg.commit = commit.clone();
                // Steps still running (cannot happen in a finished turn) are marked failed.
                changed.extend(self.fail_running());
                changed
            }
            AgentEvent::Error(e) => {
                let mut changed = self.close_reasoning();
                changed.extend(self.fail_running());
                self.msg.parts.push(Part::Error { error: e.clone(), details: e.detail().map(str::to_string) });
                changed.push(self.msg.parts.len() - 1);
                changed
            }
        };
        self.generation += 1;
        Some(MessageDelta { id: self.msg.id, generation: self.generation, changed_parts: changed })
    }

    fn step_index(&self, call_id: &str) -> Option<usize> {
        self.msg.parts.iter().rposition(|p| matches!(p, Part::Step { call_id: c, .. } if c == call_id))
    }

    fn close_reasoning(&mut self) -> Vec<usize> {
        let Some(started) = self.reasoning_started.take() else { return Vec::new() };
        let secs = started.elapsed().as_secs_f32();
        let i = self.msg.parts.iter().rposition(|p| matches!(p, Part::Reasoning { done: false, .. }));
        match i {
            Some(i) => {
                if let Part::Reasoning { done, seconds, .. } = &mut self.msg.parts[i] {
                    *done = true;
                    *seconds = secs;
                }
                vec![i]
            }
            None => Vec::new(),
        }
    }

    fn fail_running(&mut self) -> Vec<usize> {
        let mut v = Vec::new();
        for (i, p) in self.msg.parts.iter_mut().enumerate() {
            if let Part::Step { status: s @ StepStatus::Running, .. } = p {
                *s = StepStatus::Failed;
                v.push(i);
            }
        }
        v
    }
}

/// Arrays longer than `MAX_RESULT_ITEMS` (at any top-level key) are cut, with `"…truncated": n`.
fn cap_result(v: &Value) -> Value {
    match v {
        Value::Array(a) if a.len() > MAX_RESULT_ITEMS => Value::Array(a[..MAX_RESULT_ITEMS].to_vec()),
        Value::Object(o) => {
            let mut out = serde_json::Map::new();
            for (k, x) in o {
                match x {
                    Value::Array(a) if a.len() > MAX_RESULT_ITEMS => {
                        out.insert(k.clone(), Value::Array(a[..MAX_RESULT_ITEMS].to_vec()));
                        out.insert(format!("{k}_truncated"), Value::from(a.len() - MAX_RESULT_ITEMS));
                    }
                    // Note bodies never go into the card detail (the card shows the first lines only).
                    Value::String(s) if s.len() > 2000 => {
                        out.insert(k.clone(), Value::String(s.chars().take(500).collect()));
                    }
                    _ => {
                        out.insert(k.clone(), x.clone());
                    }
                }
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}

/// `true` for a finished message state the UI may show as complete.
pub fn is_terminal(ev: &AgentEvent) -> bool {
    matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error(_))
}

/// Applied/undone bookkeeping for change cards after `Journal::undo_change`.
pub fn set_change_state(msg: &mut Message, change_id: &sage_tools::ChangeId, state: ChangeState) -> bool {
    for p in &mut msg.parts {
        if let Part::Change { change, state: s } = p
            && &change.id == change_id
        {
            *s = state;
            return true;
        }
    }
    false
}
