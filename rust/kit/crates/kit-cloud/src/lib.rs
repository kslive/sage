//! Cloud LLM providers shared by the kslive apps (ported from ember-rs `ember-core/src/cloud.rs`
//! + `ember-summary/src/cloud.rs`).
//!
//! * [`provider`]: which providers exist ([`CloudProvider`]), the key region ([`CloudRegion`]) and
//!   where generation runs ([`Engine`]) with the 1.x-compatible resolution rule.
//! * [`settings`]: the persisted choice (engine / model / region) under key names the app
//!   supplies ([`CloudKeys`]) — kit owns no defaults keys.
//! * [`client`]: blocking OpenAI-compatible client ([`CloudClient`]); the API key is passed in
//!   per call ([`CloudCredential`]), kit never reads a secret store.
//! * [`chat`]: the agent path — streamed chat with native tool calling
//!   ([`CloudClient::chat_stream_tools`] → [`CloudEvent`]s), typed errors ([`ChatError`]),
//!   stream deadlines ([`StreamTimeouts`]); [`dsml`]: DeepSeek DSML leak fallback.
//! * `mock` (feature `mock`): scripted DeepSeek/GLM mock server for tests and live QA.

pub mod chat;
pub mod client;
pub mod dsml;
pub mod error;
#[cfg(feature = "mock")]
pub mod mock;
pub mod provider;
pub mod settings;

pub use chat::{
    ChatRequest, CloudEvent, CloudMessage, CloudRole, CloudToolCall, FinishReason, StreamTimeouts, ToolCallAccumulator,
    ToolChoice, TurnCollector, Usage, decode_sse, request_body,
};
pub use client::{
    ClientError, CloudClient, CloudCredential, CloudEndpoints, StreamEvent, DECODE_ERROR_TEXT, DEEPSEEK_BASE,
    GLM_CHINA_BASE, GLM_GLOBAL_BASE, GLM_PREFERRED, GLM_STREAM_REASONING_ALLOWANCE, SESSION_TIMEOUT, decode_chat,
    decode_models, glm_chat_models, glm_thinking_mandatory, is_fast, is_thinking, pick_model, stream_event,
};
pub use dsml::DsmlFilter;
pub use error::{ChatError, Lang, TimeoutKind, classify_error};
pub use provider::{CloudProvider, CloudRegion, Engine};
pub use settings::{CloudKeys, CloudPrefs};
