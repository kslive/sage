//! The seam between the harness and whatever answers the turns (reference plan, agent runtime + provider).

use crate::metrics::EngineSpec;
use crate::scenario::{Lang, Scenario, ScopeKind, Turn};
use crate::trace::TurnTrace;
use chrono::{DateTime, FixedOffset};
use std::path::Path;

/// Everything a driver needs to open a fresh session on a scenario's vault clone.
pub struct SessionSetup<'a> {
    pub scenario: &'a Scenario,
    /// The per-scenario clone (writable).
    pub vault: &'a Path,
    pub cwd: &'a str,
    pub note: Option<&'a str>,
    pub scope: ScopeKind,
    pub lang: Lang,
    pub writes: bool,
    /// Fixed clock (`replica::NOW`).
    pub now: DateTime<FixedOffset>,
    /// Deleted notes go here instead of the user's Trash.
    pub trash_dir: &'a Path,
    /// App-support root for chats/journal of this session (never `~/Library`).
    pub app_support: &'a Path,
    pub seed: u64,
}

pub trait Driver {
    fn engine(&self) -> &'static EngineSpec;
    /// New session (fresh history) for one scenario.
    fn start(&mut self, setup: &SessionSetup<'_>) -> Result<(), String>;
    /// Runs one user turn to completion; confirmation requests are answered per `turn.confirm`.
    /// `Err` = harness/engine failure (engine unavailable); agent-level errors go into `TurnTrace::error`.
    fn turn(&mut self, turn: &Turn) -> Result<TurnTrace, String>;
    /// Undoes every change of the last turn through the undo journal.
    fn undo_last_turn(&mut self) -> Result<Vec<String>, String>;
    /// Ends the session (unload nothing global; model hosts stay resident across scenarios).
    fn finish(&mut self);
}
