//! Provider-neutral failure classification. Display strings never authorize recovery.
use std::fmt;
/// Stable domain classification for [`ModelError`]. Providers must assign the
/// kind when they raise the error; retry decisions consume the kind and are
/// forbidden from parsing display strings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelErrorKind {
    /// Network failure before or during the request (connection refused,
    /// broken pipe mid-stream, DNS).
    ContextCapacity,
    ImageCapacity,
    Transport,
    /// HTTP 429 — retryable, may carry a `Retry-After` hint.
    RateLimited,
    /// Provider explicitly reported exhausted account quota (HTTP 402 or
    /// structured quota error codes).
    QuotaExhausted,
    /// HTTP 5xx — retryable server failure.
    Server,
    /// Any other HTTP 4xx — not retryable.
    Client,
    /// Authentication/authorization failure (401/403) — not retryable.
    Authentication,
    /// The response could not be parsed (invalid SSE, malformed payload).
    Decode,
    /// The request could not be constructed (serialization, reserved keys).
    Request,
    /// Cooperative cancellation or an internal absolute deadline. Providers
    /// normally return `FinishReason::Cancelled`; this kind is available when
    /// cancellation is surfaced as an error before a response exists.
    Cancelled,
    /// Model refused the request (`finish_reason = content_filter` / refusal).
    /// Non-retryable; refused content must not enter model history.
    ContentRefused,
    /// Provider returned a completed response with no text, reasoning, or tool calls.
    /// Retryable when no visible output has been emitted.
    EmptyResponse,
    /// Model produced malformed or non-object JSON arguments for a tool call.
    /// Retryable when no visible output has been emitted.
    InvalidToolArguments,
    /// Stream idle timeout or request timeout. Retryable before visible output.
    Timeout,
    /// Stream closed unexpectedly before a terminal completion marker.
    StreamClosed,
    /// Provider returned a structurally malformed response payload.
    MalformedResponse,
    /// Unclassified legacy errors raised via [`ModelError::new`].
    Other,
}

impl ModelErrorKind {
    /// Stable lowercase wire identifier for logs, telemetry, and UI hints.
    pub fn as_code(self) -> &'static str {
        match self {
            Self::ContextCapacity => "context_capacity",
            Self::ImageCapacity => "image_capacity",
            Self::Transport => "transport",
            Self::RateLimited => "rate_limited",
            Self::QuotaExhausted => "quota_exhausted",
            Self::Server => "server",
            Self::Client => "client",
            Self::Authentication => "authentication",
            Self::Decode => "decode",
            Self::Request => "request",
            Self::Cancelled => "cancelled",
            Self::ContentRefused => "content_refused",
            Self::EmptyResponse => "empty_response",
            Self::InvalidToolArguments => "invalid_tool_arguments",
            Self::Timeout => "timeout",
            Self::StreamClosed => "stream_closed",
            Self::MalformedResponse => "malformed_response",
            Self::Other => "other",
        }
    }
}

/// Optional retry guidance attached to a [`ModelError`], normally sourced
/// from an HTTP `Retry-After` header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetryHint {
    pub retry_after: std::time::Duration,
}

/// Directional presentation hint attached to a [`ModelError`] (GFB,
/// 2026-12-15). Hints never drive retry or recovery decisions — they only
/// let the frontends render an actionable explanation next to the raw
/// diagnostic. Codes are stable wire identifiers ([`ModelErrorHint::as_str`])
/// matched in presentation layers; unknown codes fall back to the generic
/// error notice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelErrorHint {
    /// The peer cut the connection while CLAT was still waiting for the
    /// first response byte, after a long silent wait (>= 25s). Measured on
    /// Volcengine Ark plan gateways: load-dependent admission cuts at
    /// 33–43s on large uncached prefills under peak load (the identical
    /// request completed in 8.5s off-peak, 2026-12-15). Every retry re-runs
    /// the same cold prefill and hits the same cut, so the actionable
    /// advice is a fresh session on that vendor or a smaller context.
    GatewayFirstByte,
    /// Model refused the request due to safety/content policy.
    ContentRefused,
    /// Account balance or provider quota is exhausted.
    QuotaExhausted,
    /// Provider returned an empty response after retries.
    EmptyResponse,
    /// Model produced invalid tool call arguments after retries.
    InvalidToolArguments,
    /// Context window exceeded even after forced compaction.
    ContextCapacity,
    /// Pre-switch compaction before failover to a narrower-context target failed.
    PreSwitchCompactionFailed,
}

impl ModelErrorHint {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GatewayFirstByte => "gateway_first_byte",
            Self::ContentRefused => "content_refused",
            Self::QuotaExhausted => "quota_exhausted",
            Self::EmptyResponse => "empty_response",
            Self::InvalidToolArguments => "invalid_tool_arguments",
            Self::ContextCapacity => "context_capacity",
            Self::PreSwitchCompactionFailed => "pre_switch_compaction_failed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelError {
    message: String,
    kind: ModelErrorKind,
    retry_hint: Option<RetryHint>,
    hint: Option<ModelErrorHint>,
    provider_request_id: Option<String>,
}

impl ModelError {
    /// Legacy constructor: uncategorized error. New code should use
    /// [`ModelError::with_kind`] so retry classification stays reliable.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ModelErrorKind::Other,
            retry_hint: None,
            hint: None,
            provider_request_id: None,
        }
    }

    pub fn with_kind(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind,
            retry_hint: None,
            hint: None,
            provider_request_id: None,
        }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::Transport, message)
    }

    pub fn request(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::Request, message)
    }

    pub fn decode(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::Decode, message)
    }

    pub fn server(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::Server, message)
    }

    pub fn content_refused(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::ContentRefused, message)
    }

    pub fn empty_response(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::EmptyResponse, message)
    }

    pub fn invalid_tool_arguments(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::InvalidToolArguments, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::Timeout, message)
    }

    pub fn stream_closed(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::StreamClosed, message)
    }

    pub fn malformed_response(message: impl Into<String>) -> Self {
        Self::with_kind(ModelErrorKind::MalformedResponse, message)
    }

    pub fn with_retry_hint(mut self, hint: RetryHint) -> Self {
        self.retry_hint = Some(hint);
        self
    }

    /// Attach a directional presentation hint. Presentation only — never
    /// consulted by retry or recovery logic.
    pub fn with_model_hint(mut self, hint: ModelErrorHint) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Attach the provider's request ID (`request-id` / `x-request-id` /
    /// `x-deepseek-request-id`) for diagnostic traceability.
    pub fn with_provider_request_id(mut self, request_id: impl Into<String>) -> Self {
        let id = request_id.into();
        if !id.trim().is_empty() {
            self.provider_request_id = Some(id);
        }
        self
    }

    pub fn kind(&self) -> ModelErrorKind {
        self.kind
    }

    pub fn retry_hint(&self) -> Option<RetryHint> {
        self.retry_hint
    }

    pub fn model_hint(&self) -> Option<ModelErrorHint> {
        self.hint
    }

    pub fn provider_request_id(&self) -> Option<&str> {
        self.provider_request_id.as_deref()
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ModelError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_hint_code_is_a_stable_wire_identifier() {
        assert_eq!(
            ModelErrorHint::GatewayFirstByte.as_str(),
            "gateway_first_byte"
        );
        assert_eq!(ModelErrorHint::ContentRefused.as_str(), "content_refused");
        assert_eq!(ModelErrorHint::QuotaExhausted.as_str(), "quota_exhausted");
        assert_eq!(ModelErrorHint::EmptyResponse.as_str(), "empty_response");
        assert_eq!(
            ModelErrorHint::InvalidToolArguments.as_str(),
            "invalid_tool_arguments"
        );
        assert_eq!(ModelErrorHint::ContextCapacity.as_str(), "context_capacity");
        assert_eq!(
            ModelErrorHint::PreSwitchCompactionFailed.as_str(),
            "pre_switch_compaction_failed"
        );
        let error = ModelError::transport("cut")
            .with_model_hint(ModelErrorHint::GatewayFirstByte)
            .with_provider_request_id("req-123");
        assert_eq!(error.model_hint(), Some(ModelErrorHint::GatewayFirstByte));
        assert_eq!(error.provider_request_id(), Some("req-123"));
        // Kind stays the retry-relevant classification; hint rides along.
        assert_eq!(error.kind(), ModelErrorKind::Transport);
        assert_eq!(
            ModelError::transport("cut").model_hint(),
            None,
            "hint must be opt-in"
        );
        assert_eq!(ModelError::transport("cut").provider_request_id(), None);
    }

    #[test]
    fn error_kind_as_code_covers_new_variants() {
        assert_eq!(ModelErrorKind::ContentRefused.as_code(), "content_refused");
        assert_eq!(ModelErrorKind::EmptyResponse.as_code(), "empty_response");
        assert_eq!(
            ModelErrorKind::InvalidToolArguments.as_code(),
            "invalid_tool_arguments"
        );
        assert_eq!(ModelErrorKind::Timeout.as_code(), "timeout");
        assert_eq!(ModelErrorKind::StreamClosed.as_code(), "stream_closed");
        assert_eq!(
            ModelErrorKind::MalformedResponse.as_code(),
            "malformed_response"
        );
    }
}
