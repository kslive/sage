//! Typed agent errors (specs/02 R15, specs/06 §7/§9). Every turn ends with visible text or one of these;
//! the chat renders them as an error card with the actions from [`AgentError::actions`].

use kit_cloud::CloudProvider;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentError {
    /// No engine is usable at all (no key, nothing downloaded).
    NoModel,
    /// The selected local model is not installed (model id).
    ModelNotDownloaded(String),
    LoadFailed(String),
    OutOfMemory,
    /// The selected cloud engine has no key (never silently another engine, ARCHITECTURE §6.10).
    NeedsKey(CloudProvider),
    CloudAuth(CloudProvider),
    CloudQuota(CloudProvider),
    CloudRateLimited(CloudProvider),
    /// No connection: offline, DNS, refused, connection lost (incl. mid-stream).
    CloudUnreachable(CloudProvider),
    /// Connect / first-token / idle stream deadline.
    CloudTimeout(CloudProvider),
    /// The provider failed on its side: HTTP 5xx, an error chunk mid-stream, a server-side abort
    /// (GLM `network_error`, DeepSeek `insufficient_system_resource`), a malformed response.
    CloudServer(CloudProvider),
    /// The prompt does not fit the model's context window (HTTP 400 / GLM 1261 / GLM abort
    /// `model_context_window_exceeded`).
    CloudContextTooLong(CloudProvider),
    /// The provider's moderation stopped the answer (GLM `sensitive`, DeepSeek `content_filter`).
    CloudContentFilter(CloudProvider),
    /// Any other 4xx: the provider refused the request (unknown model, invalid parameter); the
    /// API's own message is the detail.
    CloudRequest(CloudProvider, String),
    /// Tool-call / wall-time budget exhausted and the forced final answer failed too.
    Budget,
    Cancelled,
    /// The model produced no visible text even after the forced final answer (1.1.0 B2-14 «silent empty»).
    EmptyAnswer,
    Internal(String),
}

/// Actions offered on the error card (specs/06 §7 «Retry after error»).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorAction {
    Retry,
    AnswerLocally,
    ConnectKey(CloudProvider),
    DownloadModel,
    OpenSettings,
}

impl AgentError {
    /// Stable id persisted in session files (the chat UI maps kinds to its `Chat*` localization keys).
    pub fn kind(&self) -> &'static str {
        match self {
            AgentError::NoModel => "no_model",
            AgentError::ModelNotDownloaded(_) => "model_not_downloaded",
            AgentError::LoadFailed(_) => "load_failed",
            AgentError::OutOfMemory => "out_of_memory",
            AgentError::NeedsKey(_) => "needs_key",
            AgentError::CloudAuth(_) => "cloud_auth",
            AgentError::CloudQuota(_) => "cloud_quota",
            AgentError::CloudRateLimited(_) => "cloud_rate_limited",
            AgentError::CloudUnreachable(_) => "cloud_unreachable",
            AgentError::CloudTimeout(_) => "cloud_timeout",
            AgentError::CloudServer(_) => "cloud_server",
            AgentError::CloudContextTooLong(_) => "cloud_context_too_long",
            AgentError::CloudContentFilter(_) => "cloud_content_filter",
            AgentError::CloudRequest(..) => "cloud_request",
            AgentError::Budget => "budget",
            AgentError::Cancelled => "cancelled",
            AgentError::EmptyAnswer => "empty_answer",
            AgentError::Internal(_) => "internal",
        }
    }

    /// The cloud provider this error came from (→ «Ответить локально», decision 6).
    pub fn cloud(&self) -> Option<CloudProvider> {
        match self {
            AgentError::NeedsKey(p)
            | AgentError::CloudAuth(p)
            | AgentError::CloudQuota(p)
            | AgentError::CloudRateLimited(p)
            | AgentError::CloudUnreachable(p)
            | AgentError::CloudTimeout(p)
            | AgentError::CloudServer(p)
            | AgentError::CloudContextTooLong(p)
            | AgentError::CloudContentFilter(p) => Some(*p),
            AgentError::CloudRequest(p, _) => Some(*p),
            _ => None,
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            AgentError::ModelNotDownloaded(s) | AgentError::LoadFailed(s) | AgentError::Internal(s) | AgentError::CloudRequest(_, s) => Some(s),
            _ => None,
        }
    }

    pub fn actions(&self) -> Vec<ErrorAction> {
        use ErrorAction::*;
        match self {
            AgentError::Cancelled => vec![],
            AgentError::NoModel => vec![DownloadModel, OpenSettings],
            AgentError::ModelNotDownloaded(_) => vec![DownloadModel],
            AgentError::LoadFailed(_) | AgentError::OutOfMemory => vec![Retry, OpenSettings],
            AgentError::NeedsKey(p) | AgentError::CloudAuth(p) => vec![ConnectKey(*p), AnswerLocally],
            AgentError::CloudQuota(_)
            | AgentError::CloudRateLimited(_)
            | AgentError::CloudUnreachable(_)
            | AgentError::CloudTimeout(_)
            | AgentError::CloudServer(_)
            | AgentError::CloudRequest(..) => vec![Retry, AnswerLocally],
            // The same prompt overflows again; the local model trims history to its own window.
            AgentError::CloudContextTooLong(_) => vec![AnswerLocally],
            // The cloud filter would likely stop it again; the local model has none.
            AgentError::CloudContentFilter(_) => vec![AnswerLocally, Retry],
            AgentError::Budget | AgentError::EmptyAnswer | AgentError::Internal(_) => vec![Retry],
        }
    }
}

impl std::fmt::Display for AgentError {
    /// Developer text (logs, «Подробности»); the UI shows its localized error-card text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.cloud(), self.detail()) {
            (Some(p), Some(d)) => write!(f, "{} ({}): {d}", self.kind(), p.display_name()),
            (Some(p), None) => write!(f, "{} ({})", self.kind(), p.display_name()),
            (None, Some(d)) => write!(f, "{}: {d}", self.kind()),
            (None, None) => f.write_str(self.kind()),
        }
    }
}

impl std::error::Error for AgentError {}

#[derive(Serialize, Deserialize)]
struct Wire {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

impl Serialize for AgentError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Wire {
            kind: self.kind().to_string(),
            provider: self.cloud().map(|p| p.id().to_string()),
            detail: self.detail().map(str::to_string),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for AgentError {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = Wire::deserialize(d)?;
        let p = w.provider.as_deref().and_then(CloudProvider::from_id).unwrap_or(CloudProvider::DeepSeek);
        let detail = w.detail.unwrap_or_default();
        Ok(match w.kind.as_str() {
            "no_model" => AgentError::NoModel,
            "model_not_downloaded" => AgentError::ModelNotDownloaded(detail),
            "load_failed" => AgentError::LoadFailed(detail),
            "out_of_memory" => AgentError::OutOfMemory,
            "needs_key" => AgentError::NeedsKey(p),
            "cloud_auth" => AgentError::CloudAuth(p),
            "cloud_quota" => AgentError::CloudQuota(p),
            "cloud_rate_limited" => AgentError::CloudRateLimited(p),
            "cloud_unreachable" => AgentError::CloudUnreachable(p),
            "cloud_timeout" => AgentError::CloudTimeout(p),
            "cloud_server" => AgentError::CloudServer(p),
            "cloud_context_too_long" => AgentError::CloudContextTooLong(p),
            "cloud_content_filter" => AgentError::CloudContentFilter(p),
            "cloud_request" => AgentError::CloudRequest(p, detail),
            "budget" => AgentError::Budget,
            "cancelled" => AgentError::Cancelled,
            "empty_answer" => AgentError::EmptyAnswer,
            // Unknown kinds from a newer build: keep the card, never fail the whole session decode.
            other => AgentError::Internal(if detail.is_empty() { other.to_string() } else { detail }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_round_trip_every_kind() {
        let all = [
            AgentError::NoModel,
            AgentError::ModelNotDownloaded("qwen3.5-4b".into()),
            AgentError::LoadFailed("x".into()),
            AgentError::OutOfMemory,
            AgentError::NeedsKey(CloudProvider::Glm),
            AgentError::CloudAuth(CloudProvider::DeepSeek),
            AgentError::CloudQuota(CloudProvider::Glm),
            AgentError::CloudRateLimited(CloudProvider::DeepSeek),
            AgentError::CloudUnreachable(CloudProvider::Glm),
            AgentError::CloudTimeout(CloudProvider::DeepSeek),
            AgentError::CloudServer(CloudProvider::DeepSeek),
            AgentError::CloudContextTooLong(CloudProvider::Glm),
            AgentError::CloudContentFilter(CloudProvider::Glm),
            AgentError::CloudRequest(CloudProvider::DeepSeek, "HTTP 400: Model Not Exist".into()),
            AgentError::Budget,
            AgentError::Cancelled,
            AgentError::EmptyAnswer,
            AgentError::Internal("boom".into()),
        ];
        for e in all {
            let j = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<AgentError>(&j).unwrap(), e, "{j}");
        }
    }

    #[test]
    fn cloud_errors_offer_answer_locally_cancel_offers_nothing() {
        assert!(AgentError::CloudTimeout(CloudProvider::Glm).actions().contains(&ErrorAction::AnswerLocally));
        assert!(AgentError::Cancelled.actions().is_empty());
        assert!(!AgentError::NoModel.actions().contains(&ErrorAction::AnswerLocally));
        assert_eq!(AgentError::CloudServer(CloudProvider::DeepSeek).actions(), vec![ErrorAction::Retry, ErrorAction::AnswerLocally]);
    }
}
