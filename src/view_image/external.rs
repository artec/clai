//! `view_image` 受控项目外绝对路径访问（INV-MMU7）。
//!
//! 权限与安全模型：
//! - 敏感系统/凭据目录（`.ssh`/`.gnupg`/`.aws`/`.kube`/`.clat`/`/etc` 等）在所有模式
//!   （包括 Full Access）下永久硬拒绝；
//! - `ReadOnly` / `ProjectWrite` 必须经过交互式审批（复用 `AskUserSlot`），Headless 自动 fail-closed；
//! - `FullAccess` 免交互弹窗但仍执行敏感目录拦截、no-follow、普通文件校验、有界读与魔数校验；
//! - 宿主机绝对路径绝不返回进 journal/SSE/句柄（只保留纯文件名 `display_name`）。

use crate::i18n::UiMessage;
use crate::interaction::{AskAnswer, AskOption, AskQuestion, AskQuestionPresentation, AskUserSlot};
use crate::model::CancelToken;
use crate::permission::PermissionMode;
use crate::tool::ToolError;
use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// 项目外图片访问的会话级策略槽。
#[derive(Default)]
pub(crate) struct ExternalImagePolicy {
    asker: Option<Arc<AskUserSlot>>,
    permission_mode: Option<Arc<RwLock<PermissionMode>>>,
    approved_dirs: Mutex<HashSet<PathBuf>>,
}

impl ExternalImagePolicy {
    pub(crate) fn interactive(
        asker: Arc<AskUserSlot>,
        permission_mode: Option<Arc<RwLock<PermissionMode>>>,
    ) -> Self {
        Self {
            asker: Some(asker),
            permission_mode,
            approved_dirs: Mutex::new(HashSet::new()),
        }
    }

    pub(crate) fn clear_session_grants(&self) {
        if let Ok(mut dirs) = self.approved_dirs.lock() {
            dirs.clear();
        }
    }

    fn is_full_access(&self) -> bool {
        self.permission_mode.as_ref().is_some_and(|mode| {
            mode.read()
                .map(|m| *m == PermissionMode::FullAccess)
                .unwrap_or(false)
        })
    }

    fn dir_approved(&self, dir: &Path) -> bool {
        self.approved_dirs
            .lock()
            .map(|dirs| dirs.contains(dir))
            .unwrap_or(false)
    }

    fn remember_dir(&self, dir: PathBuf) {
        if let Ok(mut dirs) = self.approved_dirs.lock()
            && dirs.len() < 64
        {
            dirs.insert(dir);
        }
    }
}

/// 敏感目录/凭据路径硬拦截（即使 Full Access 也不允许读取外传）。
pub(super) fn is_sensitive_path(path: &Path) -> bool {
    const SENSITIVE_DIR_COMPONENTS: &[&str] = &[
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".docker",
        ".clat",
        ".azure",
        "keychains",
    ];
    let components: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => os.to_str().map(|s| s.to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if components
        .iter()
        .any(|c| SENSITIVE_DIR_COMPONENTS.contains(&c.as_str()))
    {
        return true;
    }
    if components
        .windows(2)
        .any(|pair| pair[0] == ".config" && pair[1] == "gcloud")
    {
        return true;
    }
    #[cfg(unix)]
    {
        if matches!(
            components.first().map(String::as_str),
            Some("etc" | "proc" | "sys" | "dev")
        ) {
            return true;
        }
        if components
            .windows(2)
            .any(|pair| pair[0] == "private" && pair[1] == "etc")
        {
            return true;
        }
    }
    #[cfg(windows)]
    {
        if components
            .windows(3)
            .any(|w| w[0] == "windows" && w[1] == "system32" && w[2] == "config")
        {
            return true;
        }
    }
    false
}

fn validate_absolute_input(raw: &str) -> Result<PathBuf, ToolError> {
    let path = Path::new(raw);
    let has_root = path
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    if !has_root {
        return Err(ToolError::new(
            "view_image: `absolute_path` must be an absolute path; use `project_relative_path` for project files",
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ToolError::new(
            "view_image: `absolute_path` must not contain `..` traversal components",
        ));
    }
    if is_sensitive_path(path) {
        return Err(ToolError::new(
            "view_image: reading images from sensitive system or credential directories is blocked",
        ));
    }
    Ok(path.to_path_buf())
}

fn canonical_parent_checked(path: &Path) -> Result<PathBuf, ToolError> {
    let parent = path
        .parent()
        .ok_or_else(|| ToolError::new("view_image: absolute_path has no parent directory"))?;
    let canonical = std::fs::canonicalize(parent).map_err(|error| {
        ToolError::new(format!(
            "view_image: cannot resolve parent directory: {error}"
        ))
    })?;
    if is_sensitive_path(&canonical) {
        return Err(ToolError::new(
            "view_image: reading images from sensitive system or credential directories is blocked",
        ));
    }
    Ok(canonical)
}

fn build_consent_question(display_path: &str, bytes: u64) -> AskQuestion {
    let size_kb = bytes.div_ceil(1024).max(1);
    let question = format!(
        "Allow viewing external image `{display_path}` ({size_kb} KB) and sending it to the active model provider?"
    );
    let options = vec![
        AskOption {
            label: "allow".into(),
            description: Some("Allow once for this image".into()),
        },
        AskOption {
            label: "allow_dir".into(),
            description: Some("Allow images in this folder for this session".into()),
        },
        AskOption {
            label: "deny".into(),
            description: Some("Deny reading this external image".into()),
        },
    ];
    let presentation = AskQuestionPresentation {
        question: UiMessage::new("view_image.external_consent_question")
            .arg("path", display_path.to_owned())
            .arg("size_kb", size_kb.to_string()),
        options: vec![
            UiMessage::new("view_image.external_consent_allow"),
            UiMessage::new("view_image.external_consent_allow_dir"),
            UiMessage::new("view_image.external_consent_deny"),
        ],
    };
    AskQuestion {
        question,
        options,
        allow_custom: false,
        presentation: Some(presentation),
    }
}

fn ensure_external_consent(
    policy: &ExternalImagePolicy,
    canonical_parent: &Path,
    display_path: &str,
    bytes: u64,
    cancel: &CancelToken,
) -> Result<(), ToolError> {
    if policy.is_full_access() || policy.dir_approved(canonical_parent) {
        return Ok(());
    }
    let Some(asker) = policy.asker.as_ref().and_then(|slot| slot.asker()) else {
        return Err(ToolError::new(
            "view_image: reading external absolute image paths requires interactive approval (unavailable in headless mode)",
        ));
    };
    let answer = asker.ask(build_consent_question(display_path, bytes), cancel);
    match answer {
        AskAnswer::Selected(label) if label == "allow" => Ok(()),
        AskAnswer::Selected(label) if label == "allow_dir" => {
            policy.remember_dir(canonical_parent.to_path_buf());
            Ok(())
        }
        _ => Err(ToolError::new(
            "view_image: external image access was denied by the user",
        )),
    }
}

/// 受控读取项目外绝对路径图片：敏感目录拦截 → no-follow 打开 → 大小与魔数预检 →
/// 模式/交互审批 → 同句柄有界读取，仅返回 `(bytes, display_name)`（绝不返回绝对路径）。
pub(super) fn read_external_image_bytes(
    raw_path: &str,
    policy: &ExternalImagePolicy,
    cancel: &CancelToken,
) -> Result<(Vec<u8>, String), ToolError> {
    let path = validate_absolute_input(raw_path)?;
    let canonical_parent = canonical_parent_checked(&path)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| ToolError::new("view_image: image path has no UTF-8 file name"))?
        .to_owned();
    let canonical_target = canonical_parent.join(&file_name);
    let (file, metadata) =
        crate::session::attachments::open_private_regular_file_no_follow(&canonical_target)
            .map_err(|error| {
                ToolError::new(format!("view_image: cannot open external image: {error}"))
            })?;
    let len = metadata.len();
    if len == 0 || len > crate::media::MAX_ATTACHMENT_BYTES {
        return Err(ToolError::new(format!(
            "view_image: external image exceeds the {}-byte limit or is empty",
            crate::media::MAX_ATTACHMENT_BYTES
        )));
    }
    // 先从已打开句柄读取并验证为合法图片字节，避免对非图片文件误弹审批框并消除 TOCTOU。
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(crate::media::MAX_ATTACHMENT_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| ToolError::new(format!("view_image: read external image: {error}")))?;
    if bytes.len() as u64 != len {
        return Err(ToolError::new(
            "view_image: external image changed while being read",
        ));
    }
    crate::media::validate_source_header(Path::new(&file_name), &bytes)
        .map_err(|reason| ToolError::new(format!("view_image: {reason}")))?;
    let display_path = canonical_target.display().to_string();
    ensure_external_consent(policy, &canonical_parent, &display_path, len, cancel)?;
    Ok((bytes, file_name))
}
