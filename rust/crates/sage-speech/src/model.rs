//! Main-thread dictation state of one chat composer (port of the voice part of 1.1.0
//! `ChatViewModel.swift:346-408`). The chat panel owns one [`DictationModel`], forwards session
//! events into [`DictationModel::handle`] on the main thread and applies the returned
//! [`VoiceAction`]s to its composer; the voice overlay renders `phase`, `levels`, `live_text` and the
//! timer from it.
//!
//! Deliberate differences from 1.1.0 (spec 04 §11):
//! - live text is shown in the overlay and never written into the (hidden) composer (bug 3);
//! - an empty transcript never sends the pre-typed text; it shows «Didn't catch that» (bug 6);
//! - cancel restores the typed text without a final pass (bug 7, in the session);
//! - every failure ends with a toast instead of a silent return (bug 8);
//! - the overlay shows «Requesting microphone access…» only when access is not granted yet.

use std::sync::Arc;
use std::time::Instant;

use sage_core::chat_model::{VoicePhase, voice_shows_orb_overlay};
use sage_core::formatting::{elapsed_clock, merge_voice_text};
use sage_core::localization::Key;

use crate::backend::VoiceError;
use crate::catalog::SpeechLanguage;
use crate::service::SpeechService;
use crate::session::{DictationHandle, LEVEL_BARS, LEVEL_REST, VoiceEvent};

/// What the composer must do after an event.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceAction {
    /// Set the composer text (no send).
    SetInput(String),
    /// Set the composer text to this message and send it right away (✓ = transcribe and send, 1.1.0).
    Send(String),
    /// Show a toast; `action` = button title + URL to open.
    Toast { text: Key, error: bool, action: Option<(Key, &'static str)> },
}

/// Delivers `(session, event)` to the owning model on the main thread (the app wraps
/// `run_on_main`; tests collect into a channel).
pub type Deliver = Arc<dyn Fn(u64, VoiceEvent) + Send + Sync>;

pub struct DictationModel {
    pub phase: VoicePhase,
    /// 7-bar shift register (oldest first).
    pub levels: [f32; LEVEL_BARS],
    /// Set on entering `Listening`; drives the «m:ss» timer.
    pub recording_start: Option<Instant>,
    /// Text recognized so far (overlay only).
    pub live_text: String,
    prefix: String,
    auto_send: bool,
    session: u64,
    handle: Option<DictationHandle>,
}

impl Default for DictationModel {
    fn default() -> Self {
        DictationModel::new()
    }
}

impl DictationModel {
    pub fn new() -> DictationModel {
        DictationModel {
            phase: VoicePhase::Off,
            levels: [LEVEL_REST; LEVEL_BARS],
            recording_start: None,
            live_text: String::new(),
            prefix: String::new(),
            auto_send: false,
            session: 0,
            handle: None,
        }
    }

    /// The orb overlay covers the chat (every phase but `Off`).
    pub fn shows_overlay(&self) -> bool {
        voice_shows_orb_overlay(self.phase)
    }

    /// Current session id (events of other sessions are ignored).
    pub fn session(&self) -> u64 {
        self.session
    }

    /// «m:ss» since `recording_start` (static «0:00» before Listening).
    pub fn timer_label(&self, now: Instant) -> String {
        let secs = self.recording_start.map_or(0, |s| now.saturating_duration_since(s).as_secs() as i64);
        elapsed_clock(secs)
    }

    /// Mic button (1.1.0 `toggleVoice`): Off → start; otherwise stop and put the text into the input.
    pub fn toggle(&mut self, service: &SpeechService, input: &str, deliver: Deliver) -> bool {
        if self.phase == VoicePhase::Off {
            self.start(service, input, deliver)
        } else {
            self.stop();
            true
        }
    }

    /// Starts dictation (no-op when voice input is unavailable). `input` = current composer text
    /// (kept as prefix). The recognition language is read now (fix of bug 10).
    pub fn start(&mut self, service: &SpeechService, input: &str, deliver: Deliver) -> bool {
        self.start_with(service, service.language(), input, deliver)
    }

    pub fn start_with(&mut self, service: &SpeechService, lang: SpeechLanguage, input: &str, deliver: Deliver) -> bool {
        if self.phase != VoicePhase::Off || !service.available() {
            return false;
        }
        self.session += 1;
        self.prefix = input.to_owned();
        self.auto_send = false;
        self.levels = [LEVEL_REST; LEVEL_BARS];
        self.recording_start = None;
        self.live_text.clear();
        self.phase = if service.mic_authorized() { VoicePhase::Listening } else { VoicePhase::Permission };
        let id = self.session;
        let handle = service.start(lang, Arc::new(move |ev| deliver(id, ev)));
        self.handle = Some(handle);
        true
    }

    /// Stop recording and transcribe into the input (no send).
    pub fn stop(&mut self) {
        if let Some(h) = &self.handle {
            h.confirm();
        }
    }

    /// ✓ / Enter: stop → final pass → send immediately (1.1.0).
    pub fn confirm(&mut self) {
        if self.phase == VoicePhase::Off {
            return;
        }
        self.auto_send = true;
        self.stop();
    }

    /// × / Esc / new chat / clear chat / context or vault switch: no final pass; returns the text
    /// to put back into the input (the prefix) when a session was running.
    pub fn cancel(&mut self) -> Option<String> {
        let h = self.handle.take()?;
        h.cancel();
        let was_on = self.phase != VoicePhase::Off;
        self.reset();
        was_on.then(|| self.prefix.clone())
    }

    fn reset(&mut self) {
        self.phase = VoicePhase::Off;
        self.recording_start = None;
        self.live_text.clear();
        self.auto_send = false;
        self.session += 1; // late events of the finished session are ignored
    }

    /// Applies one session event (main thread). Returns the composer actions to perform.
    pub fn handle(&mut self, session: u64, event: VoiceEvent) -> Vec<VoiceAction> {
        if session != self.session || self.handle.is_none() {
            return Vec::new();
        }
        match event {
            VoiceEvent::Phase(VoicePhase::Off) => {
                self.handle = None;
                self.reset();
                Vec::new()
            }
            VoiceEvent::Phase(p) => {
                self.phase = p;
                if p == VoicePhase::Listening && self.recording_start.is_none() {
                    self.recording_start = Some(Instant::now());
                }
                Vec::new()
            }
            VoiceEvent::Level(bars) => {
                if self.phase == VoicePhase::Listening {
                    self.levels = bars;
                }
                Vec::new()
            }
            VoiceEvent::LiveText(t) => {
                if self.phase == VoicePhase::Listening || self.phase == VoicePhase::Transcribing {
                    self.live_text = t;
                }
                Vec::new()
            }
            VoiceEvent::Final(text) => {
                let auto_send = self.auto_send;
                self.handle = None;
                self.reset();
                let transcript = text.trim();
                if transcript.is_empty() {
                    // Fix of bug 6: never send the pre-typed text for an empty transcript.
                    return vec![
                        VoiceAction::SetInput(self.prefix.clone()),
                        VoiceAction::Toast { text: Key::ToastVoiceEmpty, error: false, action: None },
                    ];
                }
                let merged = merge_voice_text(&self.prefix, transcript);
                if auto_send { vec![VoiceAction::Send(merged)] } else { vec![VoiceAction::SetInput(merged)] }
            }
            VoiceEvent::Error(e) => {
                self.handle = None;
                self.reset();
                vec![VoiceAction::SetInput(self.prefix.clone()), toast(&e)]
            }
        }
    }
}

fn toast(e: &VoiceError) -> VoiceAction {
    VoiceAction::Toast { text: e.toast(), error: true, action: e.action() }
}
