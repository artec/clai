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
    /// Provider explicitly reported exhausted account quota.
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
    /// Unclassified legacy errors raised via [`ModelError::new`].
    Other,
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
}

impl ModelErrorHint {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GatewayFirstByte => "gateway_first_byte",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelError {
    message: String,
    kind: ModelErrorKind,
    retry_hint: Option<RetryHint>,
    hint: Option<ModelErrorHint>,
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
        }
    }

    pub fn with_kind(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind,
            retry_hint: None,
            hint: None,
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

    pub fn kind(&self) -> ModelErrorKind {
        self.kind
    }

    pub fn retry_hint(&self) -> Option<RetryHint> {
        self.retry_hint
    }

    pub fn model_hint(&self) -> Option<ModelErrorHint> {
        self.hint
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
        let error = ModelError::transport("cut").with_model_hint(ModelErrorHint::GatewayFirstByte);
        assert_eq!(error.model_hint(), Some(ModelErrorHint::GatewayFirstByte));
        // Kind stays the retry-relevant classification; hint rides along.
        assert_eq!(error.kind(), ModelErrorKind::Transport);
        assert_eq!(
            ModelError::transport("cut").model_hint(),
            None,
            "hint must be opt-in"
        );
    }
}
