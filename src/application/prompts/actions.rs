use super::*;
use serde::Deserialize;

#[derive(Deserialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
    User,
    Project,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Action {
    SetEnabled {
        id: String,
        enabled: bool,
    },
    ResetOverride {
        id: String,
    },
    UpsertCustom {
        id: Option<String>,
        title: String,
        text: String,
        enabled: bool,
    },
    RemoveCustom {
        id: String,
    },
    ResetScope,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Save {
    pub(super) expected_revision: String,
    pub(super) scope: Scope,
    pub(super) action: Action,
}

fn invalid() -> ApplicationError {
    error("prompts.invalid")
}
impl TrustedProjectApplication {
    pub(crate) fn save_prompts(
        &self,
        request: Save,
    ) -> Result<PromptSettingsViewDto, ApplicationError> {
        let mut policy = self.prompt_policy()?;
        if policy.snapshot.revision != request.expected_revision {
            return Err(error("prompts.conflict"));
        }
        if let Action::SetEnabled { id, .. } | Action::ResetOverride { id } = &request.action {
            let mounted = if id == PROJECT_INSTRUCTIONS {
                self.dynamic_instructions.0.is_some()
            } else {
                self.prompts.entries().iter().any(|entry| entry.id() == *id)
                    || policy.custom_item(id).is_some()
            };
            // 允许对已卸载插件遗留的项目 override 执行 ResetOverride 清理。
            let stale_override = matches!(&request.action, Action::ResetOverride { .. })
                && request.scope == Scope::Project
                && policy.project.overrides.contains_key(id);
            if !mounted && !stale_override {
                return Err(error("prompts.unavailable"));
            }
        }
        policy.change(request.scope, request.action)?;
        let root = self.canonical_root.to_string_lossy();
        let mut next = policy.snapshot;
        if policy.project.custom.is_empty() && policy.project.overrides.is_empty() {
            next.file.projects.remove(root.as_ref());
        } else {
            next.file.projects.insert(root.to_string(), policy.project);
        }
        next.file
            .projects
            .retain(|_, project| !project.custom.is_empty() || !project.overrides.is_empty());
        next.file.validate().map_err(storage_error)?;
        // Finish all fallible model/context inspection before publishing the new revision.
        let mut view = self.prompt_view(Policy::new(next.clone(), &root))?;
        view.revision = self
            .control
            .save_prompt_settings(&request.expected_revision, &next.file)
            .map_err(storage_error)?
            .revision;
        Ok(view)
    }
}

impl Policy {
    fn change(&mut self, scope: Scope, action: Action) -> Result<(), ApplicationError> {
        let project = scope == Scope::Project;
        match action {
            Action::SetEnabled { id, enabled } if project && !id.starts_with("custom:project:") => {
                if self.user_enabled(&id) == enabled {
                    self.project.overrides.remove(&id);
                } else {
                    self.project.overrides.insert(id, enabled);
                }
            }
            Action::SetEnabled { id, enabled } if id.starts_with("custom:") => {
                let item = self
                    .items(scope)
                    .iter_mut()
                    .find(|c| matches_id(scope, &id, &c.id))
                    .ok_or_else(invalid)?;
                item.enabled = enabled;
                if !project {
                    self.prune_matching_overrides(&id, enabled);
                }
            }
            Action::SetEnabled { id, enabled } => {
                let disabled = &mut self.snapshot.file.user.disabled;
                if enabled {
                    disabled.remove(&id);
                } else {
                    disabled.insert(id.clone());
                }
                // User 状态变化后同步清理已与新默认值一致的冗余项目 override。
                self.prune_matching_overrides(&id, enabled);
            }
            Action::ResetOverride { id } if project && !id.starts_with("custom:project:") => {
                self.project.overrides.remove(&id);
            }
            Action::ResetOverride { .. } => return Err(invalid()),
            Action::ResetScope if project => self.project.overrides.clear(),
            Action::ResetScope => self.snapshot.file.user.disabled.clear(),
            Action::UpsertCustom {
                id,
                title,
                text,
                enabled,
            } => {
                let items = self.items(scope);
                let title = title.trim().to_owned();
                let text = text.trim().to_owned();
                if let Some(id) = id {
                    let current = items
                        .iter_mut()
                        .find(|c| matches_id(scope, &id, &c.id))
                        .ok_or_else(invalid)?;
                    current.title = title;
                    current.text = text;
                    current.enabled = enabled;
                } else {
                    items.push(Custom {
                        id: uuid::Uuid::new_v4().to_string(),
                        title,
                        text,
                        enabled,
                    });
                }
            }
            Action::RemoveCustom { id } => self.remove_custom(scope, &id)?,
        }
        Ok(())
    }
    /// 清理所有项目里与新 User 默认态已一致的冗余 override。
    fn prune_matching_overrides(&mut self, id: &str, enabled: bool) {
        if self.project.overrides.get(id) == Some(&enabled) {
            self.project.overrides.remove(id);
        }
        for project in self.snapshot.file.projects.values_mut() {
            if project.overrides.get(id) == Some(&enabled) {
                project.overrides.remove(id);
            }
        }
    }
    fn remove_custom(&mut self, scope: Scope, id: &str) -> Result<(), ApplicationError> {
        let project = scope == Scope::Project;
        let items = self.items(scope);
        let pos = items
            .iter()
            .position(|c| matches_id(scope, id, &c.id))
            .ok_or_else(invalid)?;
        let removed = items.remove(pos);
        if !project {
            let key = format!("custom:user:{}", removed.id);
            self.project.overrides.remove(&key);
            for p in self.snapshot.file.projects.values_mut() {
                p.overrides.remove(&key);
            }
        }
        Ok(())
    }
    fn items(&mut self, scope: Scope) -> &mut Vec<Custom> {
        match scope {
            Scope::User => &mut self.snapshot.file.user.custom,
            Scope::Project => &mut self.project.custom,
        }
    }
}
fn matches_id(scope: Scope, id: &str, short: &str) -> bool {
    let prefix = if scope == Scope::User {
        "custom:user:"
    } else {
        "custom:project:"
    };
    id == short || id.strip_prefix(prefix) == Some(short)
}
