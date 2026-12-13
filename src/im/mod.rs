//! Instant-messaging adapters shared by every frontend.
//!
//! The WeChat/iLink transport is deliberately a core protocol module: serve,
//! the TUI, and future frontends may drive binding or consume messages, but
//! none of them owns credentials, retry semantics, or wire interpretation.

pub(crate) mod atlink;
mod binding;
pub(crate) mod feishu;
mod host;
pub(crate) mod ilink;
mod qr;
mod state;
pub(crate) mod telegram;

pub(crate) use binding::{BindingSession, BindingStep};
pub(crate) use host::{AuthorizedMessageHandler, delivery_id, spawn_wechat_host};
pub(crate) use qr::{qr_svg, qr_terminal};
#[cfg(test)]
pub(crate) use state::WechatChatBinding;
pub(crate) use state::{PairingAttempt, PairingChallenge, WechatBindingStatus};
