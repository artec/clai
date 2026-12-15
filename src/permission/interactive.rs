//! Combine the base policy, prepared tool requirements and a live invocation
//! ceiling before requesting a human decision or setting a tool permit.
use super::*;

/// An invocation-specific ceiling. It cannot turn a denial into a grant.
#[derive(Debug, PartialEq, Eq)]
pub enum PermissionRestriction {
    Standard,
    Confirm,
    OnlyIfAllowed,
    Deny,
}

impl PermissionRestriction {
    fn apply(&self, decision: PermissionDecision) -> PermissionDecision {
        use PermissionDecision::*;
        match (self, &decision) {
            (_, Deny { .. } | Unavailable { .. }) => decision,
            (Self::Confirm, Allow) => Ask {
                reason: "remote operation requires confirmation".into(),
            },
            (Self::Deny, _) | (Self::OnlyIfAllowed, Ask { .. }) => Deny {
                reason: "operation outside the active remote permission profile".into(),
            },
            _ => decision,
        }
    }
}

impl InteractivePermissionPolicy {
    pub(super) fn resolve(
        &self,
        decision: PermissionDecision,
        tool: &ToolDefinition,
        call: &ToolCall,
        approval: Option<&crate::tool::PreparedApproval>,
    ) -> PermissionDecision {
        let decision = match approval {
            Some(approval) if approval.cancel.is_cancelled() => {
                return PermissionDecision::Deny {
                    reason: "application authorization is no longer active".into(),
                };
            }
            Some(approval)
                if matches!(decision, PermissionDecision::Ask { .. })
                    || (approval.required && decision == PermissionDecision::Allow) =>
            {
                PermissionDecision::Ask {
                    reason: approval.reason.clone(),
                }
            }
            _ => decision,
        };
        let restriction = self.approver.restriction(tool, call);
        let decision = restriction.apply(decision);
        let decision = match decision {
            PermissionDecision::Ask { reason } => {
                let request = PermissionRequest {
                    tool: tool.name.clone(),
                    effect: tool.effect,
                    reason,
                    arguments: approval.map_or_else(
                        || call.arguments.clone(),
                        |approval| approval.arguments.clone(),
                    ),
                    call_id: call.id.clone(),
                };
                let cancel = approval.map_or(&self.cancel, |approval| &approval.cancel);
                match self.approver.decide(request, cancel) {
                    // The approver answers with a final decision only.
                    PermissionDecision::Ask { .. } => PermissionDecision::Deny {
                        reason: "approver returned an unresolved decision".into(),
                    },
                    decision => decision,
                }
            }
            decision => decision,
        };
        // A human answer can arrive after the project was switched to a
        // different profile. Never carry that answer into a narrower scope.
        if decision == PermissionDecision::Allow
            && restriction != self.approver.restriction(tool, call)
        {
            return PermissionDecision::Deny {
                reason: "permission profile changed during authorization".into(),
            };
        }
        if let Some(approval) = approval {
            if approval.cancel.is_cancelled() {
                return PermissionDecision::Deny {
                    reason: "application authorization is no longer active".into(),
                };
            }
            if decision == PermissionDecision::Allow {
                approval
                    .permit
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        decision
    }
}
