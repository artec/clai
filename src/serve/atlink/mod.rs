//! ATLink v0 原生反向拨号远控适配器（挂载于 `clat serve` / 共享 Host）。
//!
//! 本模块实现 `atlink_client::AgentBackend`，复用共享 Host 的 `ServeShared`、
//! `EventSink` 扇出与 `InteractivePermissionPolicy` 审批表，做到：
//! - 手机/网页（`my.at.cn`）发起的对话实时同屏到电脑端 CLAT Web / Desktop / TUI；
//! - 电脑与手机双面单飞权限审批（任一端先批即自动关闭另一端弹窗）；
//! - 零 Tokio、零内部核心 owner 越界、全出站经 `redact_secrets` + `OutboundScrubber` 脱敏。

pub(crate) mod approver;
pub(crate) mod backend;
pub(crate) mod bind_flow;
mod briefing;
pub(crate) mod cli;
pub(crate) mod link;
pub(crate) mod rpc;
pub(crate) mod sink;
#[cfg(test)]
mod tests;
