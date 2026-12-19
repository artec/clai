//! One CAS domain for all projects sharing the Host lease. Never salvage prompt policy.
use super::{ControlError, ControlStorage, control_error, json_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const NAME: &str = "prompts.json";
const LIMIT: usize = 262_144;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Custom {
    pub id: String,
    pub title: String,
    pub text: String,
    pub enabled: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct User {
    pub disabled: BTreeSet<String>,
    pub custom: Vec<Custom>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Project {
    pub overrides: BTreeMap<String, bool>,
    pub custom: Vec<Custom>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PromptSettingsFile {
    unit: json_file::UnitTag,
    pub user: User,
    pub projects: BTreeMap<String, Project>,
}
#[derive(Clone, Debug)]
pub(crate) struct PromptSettingsSnapshot {
    pub file: PromptSettingsFile,
    pub revision: String,
}
fn invalid() -> ControlError {
    control_error("prompts.invalid")
}
fn limit() -> ControlError {
    control_error("prompts.limit")
}

fn validate_custom(items: &[Custom]) -> Result<(), ControlError> {
    if items.len() > 16 || items.iter().map(|c| c.text.len()).sum::<usize>() > 65_536 {
        return Err(limit());
    }
    let mut ids = BTreeSet::new();
    for c in items {
        if c.id.is_empty()
            || c.id.len() > 64
            || !c
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || !ids.insert(&c.id)
            || c.title.trim().is_empty()
            || c.text.trim().is_empty()
            || c.title.contains('\0')
            || c.text.contains('\0')
        {
            return Err(invalid());
        }
        if c.title.chars().count() > 120 || c.text.len() > 16_384 {
            return Err(limit());
        }
    }
    Ok(())
}

impl PromptSettingsFile {
    pub(crate) fn validate(&self) -> Result<(), ControlError> {
        if !self.unit.matches(("prompts", 1)) {
            return Err(invalid());
        }
        validate_custom(&self.user.custom)?;
        if self
            .user
            .disabled
            .iter()
            .any(|id| id.is_empty() || id.starts_with("custom:"))
        {
            return Err(invalid());
        }
        for (root, project) in &self.projects {
            if !std::path::Path::new(root).is_absolute() || root.contains('\0') {
                return Err(invalid());
            }
            validate_custom(&project.custom)?;
            for id in project.overrides.keys() {
                if id.is_empty()
                    || (id.starts_with("custom:")
                        && !self
                            .user
                            .custom
                            .iter()
                            .any(|item| id.strip_prefix("custom:user:") == Some(item.id.as_str())))
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}
fn revision(bytes: Option<&[u8]>) -> String {
    let mut hash = Sha256::new();
    hash.update([u8::from(bytes.is_some())]);
    hash.update(bytes.unwrap_or_default());
    format!("{:x}", hash.finalize())
}
impl ControlStorage {
    fn load_prompts(
        &self,
        cache: &mut Option<PromptSettingsSnapshot>,
    ) -> Result<PromptSettingsSnapshot, ControlError> {
        let bytes = json_file::read_file(&self.dir, NAME, Some(LIMIT))
            .map_err(|_| control_error("prompts.read_error"))?;
        let revision = revision(bytes.as_deref());
        if let Some(snapshot) = cache
            && snapshot.revision == revision
        {
            return Ok(snapshot.clone());
        }
        let file = match bytes {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| invalid())?,
            None => PromptSettingsFile {
                unit: json_file::UnitTag::new("prompts", 1),
                user: User::default(),
                projects: BTreeMap::new(),
            },
        };
        file.validate()?;
        let snapshot = PromptSettingsSnapshot { file, revision };
        *cache = Some(snapshot.clone());
        Ok(snapshot)
    }
    pub(crate) fn read_prompt_settings(&self) -> Result<PromptSettingsSnapshot, ControlError> {
        let mut cache = self
            .prompt_cache
            .lock()
            .map_err(|_| control_error("prompts.read_error"))?;
        self.load_prompts(&mut cache)
    }
    pub(crate) fn save_prompt_settings(
        &self,
        expected_revision: &str,
        next: &PromptSettingsFile,
    ) -> Result<PromptSettingsSnapshot, ControlError> {
        let mut cache = self
            .prompt_cache
            .lock()
            .map_err(|_| control_error("prompts.write_error"))?;
        if self.load_prompts(&mut cache)?.revision != expected_revision {
            return Err(control_error("prompts.conflict"));
        }
        next.validate()?;
        let text = serde_json::to_string_pretty(next).map_err(|_| invalid())?;
        if text.len() > LIMIT {
            return Err(limit());
        }
        crate::private_fs::write_text_atomic_in_dir(&self.dir, NAME, &text)
            .map_err(|_| control_error("prompts.write_error"))?;
        let snapshot = PromptSettingsSnapshot {
            file: next.clone(),
            revision: revision(Some(text.as_bytes())),
        };
        *cache = Some(snapshot.clone());
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup(name: &str) -> (std::path::PathBuf, ControlStorage) {
        let (root, _) = crate::test_support::roots(name);
        crate::control_storage::sentinel::initialize(&root).unwrap();
        let storage = ControlStorage::open_ready(&root).unwrap();
        (root, storage)
    }
    #[test]
    fn prompt_settings_concurrent_writers_cannot_both_commit() {
        let (root, store) = setup("prompt-writers");
        let first = store.read_prompt_settings().unwrap();
        let write = |id: &str| {
            let mut next = first.file.clone();
            next.user.disabled.insert(id.into());
            store.save_prompt_settings(&first.revision, &next)
        };
        let (one, two) = std::thread::scope(|scope| {
            let one = scope.spawn(|| write("builtin.project_instructions"));
            let two = write("builtin.reply_links:clat:reply-links");
            (one.join().unwrap(), two)
        });
        let (won, lost) = if let Ok(one) = one {
            (one, two.unwrap_err())
        } else {
            (two.unwrap(), one.unwrap_err())
        };
        assert_eq!(lost.0, "prompts.conflict");
        assert_eq!(store.read_prompt_settings().unwrap().revision, won.revision);
        drop(store);
        crate::test_support::cleanup_tree(root.parent().unwrap());
    }
    #[test]
    fn prompt_settings_cas_and_corruption_never_overwrite() {
        let (root, store) = setup("prompt-cas");
        let first = store.read_prompt_settings().unwrap();
        let mut next = first.file.clone();
        next.user
            .disabled
            .insert("builtin.project_instructions".into());
        let saved = store.save_prompt_settings(&first.revision, &next).unwrap();
        let path = root.join(NAME);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            store
                .save_prompt_settings(&first.revision, &first.file)
                .unwrap_err()
                .0,
            "prompts.conflict"
        );
        assert_eq!(bytes, fs::read(&path).unwrap());
        for malformed in [
            b"{".to_vec(),
            {
                next.unit.version = 2;
                serde_json::to_vec(&next).unwrap()
            },
            vec![b' '; LIMIT + 1],
        ] {
            fs::write(&path, &malformed).unwrap();
            assert!(store.read_prompt_settings().is_err());
            assert!(
                store
                    .save_prompt_settings(&saved.revision, &first.file)
                    .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), malformed);
        }
        drop(store);
        crate::test_support::cleanup_tree(root.parent().unwrap());
    }
    #[cfg(unix)]
    #[test]
    fn prompt_settings_refuse_symlinks_on_read_and_save() {
        let (root, store) = setup("prompt-links");
        let first = store.read_prompt_settings().unwrap();
        let target = root.join("target");
        fs::write(&target, serde_json::to_vec(&first.file).unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, root.join(NAME)).unwrap();
        assert!(store.read_prompt_settings().is_err());
        assert!(
            store
                .save_prompt_settings(&first.revision, &first.file)
                .is_err()
        );
        assert!(root.join(NAME).is_symlink());
        drop(store);
        crate::test_support::cleanup_tree(root.parent().unwrap());
    }
    #[test]
    fn prompt_settings_validate_whole_file_before_writing() {
        let (root, store) = setup("prompt-limits");
        let first = store.read_prompt_settings().unwrap();
        let custom = |id: &str, title: &str, text: &str| Custom {
            id: id.into(),
            title: title.into(),
            text: text.into(),
            enabled: true,
        };
        for items in [
            vec![custom("1", " ", "text")],
            vec![custom("1", "name", "\n")],
            vec![custom("../1", "name", "text")],
            vec![custom("1", &"字".repeat(121), "text")],
            vec![custom("1", "name", &"字".repeat(5462))],
            vec![custom("1", "a", "a"), custom("1", "b", "b")],
            (0..17)
                .map(|i| custom(&i.to_string(), "name", "ok"))
                .collect(),
            (0..5)
                .map(|i| custom(&i.to_string(), "name", &"x".repeat(14_000)))
                .collect(),
            (0..4)
                .map(|i| custom(&i.to_string(), "name", &"\0".repeat(16_384)))
                .collect(),
        ] {
            let mut file = first.file.clone();
            file.user.custom = items;
            assert!(store.save_prompt_settings(&first.revision, &file).is_err());
            assert!(!root.join(NAME).exists());
        }
        drop(store);
        crate::test_support::cleanup_tree(root.parent().unwrap());
    }
}
