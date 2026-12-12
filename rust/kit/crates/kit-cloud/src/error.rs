//! Typed errors of the agent chat path ([`crate::CloudClient::chat_stream_tools`]): one class per
//! thing the user can act on (fix the key, top up, wait, check the network, start a new chat),
//! with short ru/en messages. Classification reads the HTTP status, the provider's business
//! code (GLM `error.code`, <https://docs.z.ai/api-reference/api-code>) and the API message.

use std::time::Duration;

use crate::provider::CloudProvider;

/// Which stream deadline fired (defaults in [`crate::StreamTimeouts`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimeoutKind {
    /// No response head within `connect` (15 s).
    Connect,
    /// Head received, but no text / reasoning / tool-call delta within `first_token` (60 s).
    FirstToken,
    /// The stream started, then stalled longer than `idle`.
    Idle,
}

/// UI language of [`ChatError::user_message`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Lang {
    #[default]
    En,
    Ru,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatError {
    /// 401 / 403, GLM codes 1000–1005: the key is wrong, expired or revoked.
    Auth(String),
    /// 402 (DeepSeek "Insufficient Balance"), GLM 1113 / 1308–1321 (balance, plan or usage limit).
    Quota(String),
    /// 429 (DeepSeek), GLM 1302 / 1305: too many requests or the service is overloaded.
    RateLimited { retry_after: Option<Duration>, message: String },
    /// No connection: offline, DNS, refused, dropped mid-stream.
    Unreachable(String),
    /// A stream deadline fired (fires once; the request is cancelled).
    Timeout(TimeoutKind),
    /// The prompt does not fit the model's context window (GLM 1261, "maximum context length").
    ContextTooLong(String),
    /// Any other non-2xx status (5xx, 400/422 bad request): status + the API's message.
    Server(u16, String),
    /// The response is not the expected JSON / SSE shape.
    Decode(String),
    /// The caller's [`kit_platform::http::CancelToken`] fired. Never a provider failure.
    Cancelled,
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatError::Auth(m) => write!(f, "auth rejected: {m}"),
            ChatError::Quota(m) => write!(f, "quota exhausted: {m}"),
            ChatError::RateLimited { retry_after: Some(d), message } => {
                write!(f, "rate limited (retry after {} s): {message}", d.as_secs())
            }
            ChatError::RateLimited { retry_after: None, message } => write!(f, "rate limited: {message}"),
            ChatError::Unreachable(m) => write!(f, "unreachable: {m}"),
            ChatError::Timeout(k) => write!(f, "timeout: {k:?}"),
            ChatError::ContextTooLong(m) => write!(f, "context too long: {m}"),
            ChatError::Server(code, m) => write!(f, "HTTP {code}: {m}"),
            ChatError::Decode(m) => write!(f, "bad response: {m}"),
            ChatError::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for ChatError {}

impl ChatError {
    /// One short sentence for the chat error card (the card adds the actions: fix key, answer
    /// locally, retry). `Server` appends the API's own message (≤ 160 chars).
    pub fn user_message(&self, provider: CloudProvider, lang: Lang) -> String {
        let p = provider.display_name();
        let ru = lang == Lang::Ru;
        match self {
            ChatError::Auth(_) if ru => format!("{p} не принял ключ API. Проверьте ключ в настройках."),
            ChatError::Auth(_) => format!("{p} rejected the API key. Check the key in Settings."),
            ChatError::Quota(_) if ru => format!("{p}: закончились средства или лимит. Пополните баланс."),
            ChatError::Quota(_) => format!("{p}: out of balance or usage limit. Top up your account."),
            ChatError::RateLimited { .. } if ru => format!("{p} перегружен или слишком много запросов. Повторите через минуту."),
            ChatError::RateLimited { .. } => format!("{p} is busy or got too many requests. Try again in a minute."),
            ChatError::Unreachable(_) if ru => format!("Нет связи с {p}. Проверьте интернет."),
            ChatError::Unreachable(_) => format!("Can't reach {p}. Check your internet connection."),
            ChatError::Timeout(TimeoutKind::Connect) if ru => format!("{p} не отвечает."),
            ChatError::Timeout(TimeoutKind::Connect) => format!("{p} is not responding."),
            ChatError::Timeout(TimeoutKind::FirstToken) if ru => format!("{p} слишком долго не начинает ответ."),
            ChatError::Timeout(TimeoutKind::FirstToken) => format!("{p} is taking too long to start answering."),
            ChatError::Timeout(TimeoutKind::Idle) if ru => format!("{p} перестал отвечать посреди ответа."),
            ChatError::Timeout(TimeoutKind::Idle) => format!("{p} stopped answering mid-reply."),
            ChatError::ContextTooLong(_) if ru => format!("Разговор слишком длинный для {p}. Начните новый чат."),
            ChatError::ContextTooLong(_) => format!("The conversation is too long for {p}. Start a new chat."),
            ChatError::Server(code, m) => {
                let m: String = m.chars().take(160).collect();
                let lead = if ru { format!("Ошибка {p} ({code})") } else { format!("{p} error ({code})") };
                if m.trim().is_empty() { format!("{lead}.") } else { format!("{lead}: {m}") }
            }
            ChatError::Decode(_) if ru => format!("{p} прислал непонятный ответ."),
            ChatError::Decode(_) => format!("{p} sent an unexpected response."),
            ChatError::Cancelled if ru => "Остановлено.".to_string(),
            ChatError::Cancelled => "Stopped.".to_string(),
        }
    }
}

/// `{"error":{"message":…, "code":…}}` (OpenAI / DeepSeek / GLM shape) or `{"error":"…"}` →
/// (business code, message). Non-JSON bodies → (None, trimmed body ≤ 300 chars).
fn error_parts(body: &str) -> (Option<String>, String) {
    let fallback = || body.trim().chars().take(300).collect::<String>();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body.trim()) else { return (None, fallback()) };
    let Some(e) = v.get("error") else { return (None, fallback()) };
    let msg = e.get("message").and_then(|m| m.as_str()).or_else(|| e.as_str()).map(str::to_string).unwrap_or_else(fallback);
    let code = e.get("code").and_then(|c| c.as_str().map(str::to_string).or_else(|| c.as_i64().map(|n| n.to_string())));
    (code, msg)
}

fn mentions(msg: &str, needles: &[&str]) -> bool {
    let l = msg.to_lowercase();
    needles.iter().any(|n| l.contains(n))
}

const CONTEXT_HINTS: [&str; 5] = ["context length", "context window", "maximum context", "prompt too long", "too many tokens"];
const QUOTA_HINTS: [&str; 4] = ["insufficient balance", "balance", "quota", "recharge"];

/// Non-2xx response (or an in-stream `{"error":…}` chunk, `status` 0) → typed error.
pub fn classify_error(status: u16, body: &str, retry_after: Option<Duration>) -> ChatError {
    let (code, message) = error_parts(body);
    // 5xx is the provider's side whatever the body says (GLM sends overload as 429 + 1305).
    if status >= 500 {
        return ChatError::Server(status, message);
    }
    // GLM business codes are precise; check them first.
    if let Some(n) = code.as_deref().and_then(|c| c.parse::<u32>().ok()) {
        match n {
            1000..=1005 => return ChatError::Auth(message),
            1113 | 1308..=1321 => return ChatError::Quota(message),
            1302 | 1305 => return ChatError::RateLimited { retry_after, message },
            1261 => return ChatError::ContextTooLong(message),
            _ => {}
        }
    }
    match status {
        401 | 403 => ChatError::Auth(message),
        402 => ChatError::Quota(message),
        429 if mentions(&message, &QUOTA_HINTS) => ChatError::Quota(message),
        429 => ChatError::RateLimited { retry_after, message },
        400 | 413 | 422 if mentions(&message, &CONTEXT_HINTS) => ChatError::ContextTooLong(message),
        0 if mentions(&message, &CONTEXT_HINTS) => ChatError::ContextTooLong(message),
        0 if mentions(&message, &QUOTA_HINTS) => ChatError::Quota(message),
        0 if mentions(&message, &["rate limit", "too many requests", "overloaded"]) => {
            ChatError::RateLimited { retry_after, message }
        }
        0 => ChatError::Server(0, message),
        s => ChatError::Server(s, message),
    }
}

/// `Retry-After` header (seconds form; the HTTP-date form is ignored).
pub(crate) fn retry_after(header: Option<&str>) -> Option<Duration> {
    header.and_then(|h| h.trim().parse::<u64>().ok()).map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_statuses() {
        let b = |m: &str| format!(r#"{{"error":{{"message":"{m}","type":"x","code":"invalid_request_error"}}}}"#);
        assert_eq!(classify_error(401, &b("Authentication Fails"), None), ChatError::Auth("Authentication Fails (code invalid_request_error)".into()).strip());
        assert!(matches!(classify_error(402, &b("Insufficient Balance"), None), ChatError::Quota(_)));
        assert!(matches!(
            classify_error(429, &b("Rate Limit Reached"), Some(Duration::from_secs(7))),
            ChatError::RateLimited { retry_after: Some(d), .. } if d.as_secs() == 7
        ));
        assert!(matches!(classify_error(503, &b("Server Overloaded"), None), ChatError::Server(503, _)));
        assert!(matches!(
            classify_error(400, &b("This model's maximum context length is 131072 tokens"), None),
            ChatError::ContextTooLong(_)
        ));
        assert_eq!(classify_error(500, "<html>oops</html>", None), ChatError::Server(500, "<html>oops</html>".into()));
    }

    impl ChatError {
        /// Test helper: drop the "(code …)" suffix the expectation above spelled out.
        fn strip(self) -> ChatError {
            match self {
                ChatError::Auth(m) => ChatError::Auth(m.replace(" (code invalid_request_error)", "")),
                o => o,
            }
        }
    }

    #[test]
    fn glm_business_codes_win_over_status() {
        let b = |c: &str, m: &str| format!(r#"{{"error":{{"code":"{c}","message":"{m}"}}}}"#);
        assert!(matches!(classify_error(429, &b("1113", "Insufficient balance"), None), ChatError::Quota(_)));
        assert!(matches!(classify_error(429, &b("1308", "Usage limit reached"), None), ChatError::Quota(_)));
        assert!(matches!(classify_error(429, &b("1302", "Rate limit reached for requests"), None), ChatError::RateLimited { .. }));
        assert!(matches!(classify_error(429, &b("1305", "overloaded"), None), ChatError::RateLimited { .. }));
        assert!(matches!(classify_error(401, &b("1000", "Authentication Failed"), None), ChatError::Auth(_)));
        assert!(matches!(classify_error(400, &b("1261", "Prompt too long"), None), ChatError::ContextTooLong(_)));
        assert!(matches!(classify_error(400, &b("1214", "Parameter invalid"), None), ChatError::Server(400, _)));
        // 5xx stays a server error even with a business code in the body.
        assert!(matches!(classify_error(503, &b("1305", "Server Overloaded"), None), ChatError::Server(503, _)));
        assert!(matches!(classify_error(500, &b("1200", "Internal Server Error"), None), ChatError::Server(500, _)));
    }

    #[test]
    fn user_messages_are_short_and_named() {
        let e = ChatError::Auth("x".into());
        assert_eq!(e.user_message(CloudProvider::DeepSeek, Lang::En), "DeepSeek rejected the API key. Check the key in Settings.");
        assert_eq!(e.user_message(CloudProvider::Glm, Lang::Ru), "GLM не принял ключ API. Проверьте ключ в настройках.");
        assert_eq!(
            ChatError::Server(500, "boom".into()).user_message(CloudProvider::DeepSeek, Lang::En),
            "DeepSeek error (500): boom"
        );
        assert_eq!(ChatError::Cancelled.user_message(CloudProvider::DeepSeek, Lang::Ru), "Остановлено.");
    }
}
