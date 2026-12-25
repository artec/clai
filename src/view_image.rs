//! MM-2/W5 + MM-U4/U6 核心原生视觉检查工具。
//!
//! 权威源四选一（互斥）：
//! - `attachment_id`：当前会话已可达的附件（支持从高清源图直接 `crop` 局部放大）；
//! - `project_relative_path`：项目内纯相对路径（零确认 no-follow 读取）；
//! - `run_scratch_ref`：当前 run 核心铸造的不可伪造临时引用；
//! - `absolute_path`：项目外绝对路径（敏感目录永久硬拦截；ReadOnly/ProjectWrite 交互审批；
//!   FullAccess 免弹窗；Headless fail-closed；路径永不落盘 journal/SSE）。

#[path = "view_image/crop.rs"]
mod crop;
#[path = "view_image/external.rs"]
pub(crate) mod external;
#[path = "view_image/tool.rs"]
mod tool;

pub(crate) use tool::ViewImageTool;

use crate::message::{ContentBlock, JournalImage};
use crate::model::{ContentPart, ImageHandleMeta};
use crate::tool::{ToolError, ToolResult, ToolResultTransformer};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const SCRATCH_PREFIX: &str = "run-scratch:";
const MAX_SCRATCH_IMAGES: usize = 8;
const MAX_SCRATCH_BYTES: usize = 32 * 1024 * 1024;
/// A single provider turn cannot carry more than twelve image blocks. Pending
/// entries exist only between a successful tool invocation and its result
/// transformer, so this is an in-flight bound rather than a per-run quota.
const MAX_PENDING_IMAGES: usize = 12;

#[derive(Clone)]
struct ScratchImage {
    pub(super) bytes: Vec<u8>,
    pub(super) display_name: String,
}

#[derive(Default)]
struct State {
    active: bool,
    /// One attachment may be requested by several parallel tool calls. Keep a
    /// small stack per id so each result consumes exactly one authority entry,
    /// rather than letting the last invocation overwrite the earlier ones.
    pending: HashMap<String, Vec<JournalImage>>,
    pending_images: usize,
    scratch: HashMap<String, ScratchImage>,
    scratch_bytes: usize,
}

/// Project-owned runtime slot shared by the tool, its result transformer, and
/// future trusted screenshot producers. It stores only bounded current-run
/// bytes and transient attachment paths; `clear` revokes the whole generation.
pub(crate) struct ViewImageState {
    inner: Mutex<State>,
    external: Arc<external::ExternalImagePolicy>,
}

impl Default for ViewImageState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(State::default()),
            external: Arc::new(external::ExternalImagePolicy::default()),
        }
    }
}

impl ViewImageState {
    pub(crate) fn with_external_policy(external: Arc<external::ExternalImagePolicy>) -> Self {
        Self {
            inner: Mutex::new(State::default()),
            external,
        }
    }

    pub(crate) fn external_policy(&self) -> Arc<external::ExternalImagePolicy> {
        Arc::clone(&self.external)
    }

    pub(crate) fn clear_external_grants(&self) {
        self.external.clear_session_grants();
    }
    pub(crate) fn begin_run(&self) {
        let mut state = self.inner.lock().expect("view-image state");
        *state = State {
            active: true,
            ..State::default()
        };
    }

    pub(crate) fn clear(&self) {
        *self.inner.lock().expect("view-image state") = State::default();
    }

    fn remember(&self, image: JournalImage) -> Result<(), ToolError> {
        let mut state = self.inner.lock().expect("view-image state");
        if !state.active {
            return Err(ToolError::new(
                "view_image is unavailable outside an active run",
            ));
        }
        if state.pending_images >= MAX_PENDING_IMAGES {
            return Err(ToolError::new(
                "view_image has too many pending image results in this model step",
            ));
        }
        state
            .pending
            .entry(image.descriptor.attachment_id.clone())
            .or_default()
            .push(image);
        state.pending_images += 1;
        Ok(())
    }

    fn take_pending(&self, attachment_id: &str) -> Option<JournalImage> {
        let mut state = self.inner.lock().ok()?;
        let image = state.pending.get_mut(attachment_id)?.pop();
        if state.pending.get(attachment_id).is_some_and(Vec::is_empty) {
            state.pending.remove(attachment_id);
        }
        if image.is_some() {
            state.pending_images = state.pending_images.saturating_sub(1);
        }
        image
    }

    fn scratch(&self, reference: &str) -> Option<ScratchImage> {
        self.inner.lock().ok()?.scratch.get(reference).cloned()
    }

    /// Mint a current-run opaque reference from bytes already produced by a
    /// trusted core tool. No model/user string can add entries to this map.
    #[allow(dead_code)]
    pub(crate) fn mint_scratch(
        &self,
        bytes: Vec<u8>,
        display_name: impl Into<String>,
    ) -> Result<String, ToolError> {
        let mut state = self.inner.lock().expect("view-image state");
        if !state.active {
            return Err(ToolError::new(
                "cannot mint image scratch outside an active run",
            ));
        }
        if state.scratch.len() >= MAX_SCRATCH_IMAGES
            || state.scratch_bytes.saturating_add(bytes.len()) > MAX_SCRATCH_BYTES
        {
            return Err(ToolError::new("run image scratch budget exceeded"));
        }
        let reference = format!("{SCRATCH_PREFIX}{}", uuid::Uuid::new_v4().simple());
        state.scratch_bytes += bytes.len();
        state.scratch.insert(
            reference.clone(),
            ScratchImage {
                bytes,
                display_name: display_name.into(),
            },
        );
        Ok(reference)
    }
}

pub(crate) struct ViewImageResultTransformer {
    state: Arc<ViewImageState>,
}

impl ViewImageResultTransformer {
    pub(crate) fn new(state: Arc<ViewImageState>) -> Self {
        Self { state }
    }
}

impl ToolResultTransformer for ViewImageResultTransformer {
    fn transform_result(&self, result: &mut ToolResult) {
        if result.tool_name != "view_image" || result.is_error {
            return;
        }
        let crop_summary = result
            .output
            .pointer("/crop/summary")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut parts = Vec::new();
        for block in &result.blocks {
            let ContentBlock::Image { attachment } = block else {
                continue;
            };
            let Some(image) = self.state.take_pending(&attachment.attachment_id) else {
                result.is_error = true;
                result.output = json!({
                    "error": "view_image result lost its current-run attachment authority"
                });
                result.blocks.clear();
                result.image_parts.clear();
                return;
            };
            let mut meta = ImageHandleMeta::from_descriptor(&image.descriptor);
            meta.crop_summary = crop_summary.clone();
            parts.push(ContentPart::image_with_meta(
                image.path,
                image.descriptor.media_type.clone(),
                meta,
            ));
        }
        result.image_parts = parts;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::AttachmentDescriptor;
    use crate::model::CancelToken;

    fn pending_image(id: &str) -> JournalImage {
        JournalImage {
            descriptor: AttachmentDescriptor {
                attachment_id: id.into(),
                media_type: "image/png".into(),
                width: 1,
                height: 1,
                bytes: 1,
                display_name: Some("fixture.png".into()),
                original_width: None,
                original_height: None,
            },
            path: format!("/private/fixture-{id}.png"),
        }
    }

    #[test]
    fn scratch_refs_are_current_run_bounded_and_unforgeable() {
        let state = ViewImageState::default();
        assert!(state.mint_scratch(vec![1], "x.png").is_err());
        state.begin_run();
        let minted = state.mint_scratch(vec![1, 2], "x.png").expect("mint");
        assert!(minted.starts_with(SCRATCH_PREFIX));
        assert!(state.scratch(&minted).is_some());
        assert!(state.scratch("run-scratch:forged").is_none());
        state.clear();
        assert!(state.scratch(&minted).is_none());
    }

    /// The authority cache is only a handoff between invoke and result
    /// transformation. A long tool loop must therefore not retain every
    /// historic image; consuming one result frees precisely one slot. The
    /// same attachment may still be in flight for more than one call.
    #[test]
    fn pending_image_authority_is_bounded_and_consumed_per_result() {
        let state = ViewImageState::default();
        state.begin_run();
        for index in 0..MAX_PENDING_IMAGES {
            state
                .remember(pending_image(&format!("image-{index}")))
                .expect("within in-flight bound");
        }
        assert!(
            state.remember(pending_image("over-limit")).is_err(),
            "a model step cannot accumulate unbounded pending image authority"
        );

        assert!(state.take_pending("image-0").is_some());
        assert!(
            state.remember(pending_image("replacement")).is_ok(),
            "consuming a result must release exactly one slot"
        );
        assert!(state.take_pending("missing").is_none());

        let repeated = ViewImageState::default();
        repeated.begin_run();
        repeated
            .remember(pending_image("same-attachment"))
            .expect("first parallel call");
        repeated
            .remember(pending_image("same-attachment"))
            .expect("second parallel call");
        assert!(repeated.take_pending("same-attachment").is_some());
        assert!(repeated.take_pending("same-attachment").is_some());
        assert!(repeated.take_pending("same-attachment").is_none());
    }

    #[test]
    fn view_image_crop_zooms_into_high_res_source_with_normalized_and_pixel_coords() {
        use image::GenericImageView as _;
        // 构造 600×3000 上红下蓝高清长图，验证裁剪从高清原图直切而非 2048 预览缩略图。
        let mut img = image::RgbImage::new(600, 3000);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let _ = x;
            *px = if y < 1500 {
                image::Rgb([220, 20, 20])
            } else {
                image::Rgb([20, 40, 230])
            };
        }
        let mut source = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut source),
                image::ImageFormat::Png,
            )
            .unwrap();

        let spec = crop::parse_crop_spec(&json!({
            "crop": { "x": 0.0, "y": 0.5, "width": 1.0, "height": 0.5 }
        }))
        .unwrap()
        .unwrap();
        let cropped = crop::apply_crop_to_bytes(&source, "table.png", &spec).unwrap();
        assert_eq!(cropped.pixel_rect, (0, 1500, 600, 1500));
        assert_eq!(cropped.source_dims, (600, 3000));
        assert!(cropped.summary.contains("600x3000px"));
        let decoded = image::load_from_memory(&cropped.bytes).unwrap();
        assert_eq!(decoded.dimensions(), (600, 1500));
        assert_eq!(decoded.get_pixel(10, 10), image::Rgba([20, 40, 230, 255]));

        // 像素坐标模式。
        let px_spec = crop::parse_crop_spec(&json!({
            "crop": { "x": 100, "y": 100, "width": 200, "height": 100, "unit": "pixels" }
        }))
        .unwrap()
        .unwrap();
        let px_cropped = crop::apply_crop_to_bytes(&source, "table.png", &px_spec).unwrap();
        assert_eq!(px_cropped.pixel_rect, (100, 100, 200, 100));

        // 越界与过小区域必须被拒绝。
        let oob = crop::parse_crop_spec(&json!({
            "crop": { "x": 0.9, "y": 0.0, "width": 0.5, "height": 0.5 }
        }))
        .unwrap()
        .unwrap();
        assert!(crop::apply_crop_to_bytes(&source, "table.png", &oob).is_err());

        let tiny = crop::parse_crop_spec(&json!({
            "crop": { "x": 0, "y": 0, "width": 4, "height": 4, "unit": "pixels" }
        }))
        .unwrap()
        .unwrap();
        assert!(crop::apply_crop_to_bytes(&source, "table.png", &tiny).is_err());
    }

    #[test]
    fn external_absolute_path_enforces_consent_full_access_headless_and_sensitive_fence() {
        let base = std::env::temp_dir().join(format!(
            "clat-ext-view-image-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let shots = base.join("shots");
        let ssh = base.join(".ssh");
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::create_dir_all(&ssh).unwrap();
        let shot1 = shots.join("s1.png");
        let shot2 = shots.join("s2.png");
        let leak = ssh.join("leak.png");
        let png = crate::test_support::png_bytes(8, 8, [5, 10, 15]);
        std::fs::write(&shot1, &png).unwrap();
        std::fs::write(&shot2, &png).unwrap();
        std::fs::write(&leak, &png).unwrap();
        let cancel = CancelToken::new();

        // 1. Headless（无 asker）→ fail-closed 拒绝。
        let headless = external::ExternalImagePolicy::default();
        assert!(
            external::read_external_image_bytes(shot1.to_str().unwrap(), &headless, &cancel)
                .is_err()
        );

        // 2. ProjectWrite + 用户拒绝 → 拒绝。
        let mode = Arc::new(std::sync::RwLock::new(
            crate::permission::PermissionMode::ProjectWrite,
        ));
        let asker_slot = crate::interaction::AskUserSlot::shared();
        let deny_asker = Arc::new(crate::test_support::ScriptedAsker {
            selected: "deny".into(),
            asked: Mutex::new(Vec::new()),
        });
        asker_slot.install(Some(
            Arc::clone(&deny_asker) as Arc<dyn crate::interaction::UserAsker>
        ));
        let policy =
            external::ExternalImagePolicy::interactive(Arc::clone(&asker_slot), Some(mode.clone()));
        assert!(
            external::read_external_image_bytes(shot1.to_str().unwrap(), &policy, &cancel).is_err()
        );
        assert_eq!(deny_asker.asked.lock().unwrap().len(), 1);

        // 3. ProjectWrite + 用户选 allow_dir → 首次询问，同目录第二张免询问且仅返文件名。
        let allow_asker = Arc::new(crate::test_support::ScriptedAsker {
            selected: "allow_dir".into(),
            asked: Mutex::new(Vec::new()),
        });
        asker_slot.install(Some(
            Arc::clone(&allow_asker) as Arc<dyn crate::interaction::UserAsker>
        ));
        let (bytes1, name1) =
            external::read_external_image_bytes(shot1.to_str().unwrap(), &policy, &cancel)
                .expect("allow_dir permits first shot");
        assert_eq!(bytes1, png);
        assert_eq!(name1, "s1.png");
        assert_eq!(allow_asker.asked.lock().unwrap().len(), 1);
        let (_, name2) =
            external::read_external_image_bytes(shot2.to_str().unwrap(), &policy, &cancel)
                .expect("second shot in approved folder skips prompt");
        assert_eq!(name2, "s2.png");
        assert_eq!(allow_asker.asked.lock().unwrap().len(), 1);

        // 4. FullAccess → 普通外部目录免询问放行，但 .ssh 敏感目录仍然硬拒绝！
        policy.clear_session_grants();
        *mode.write().unwrap() = crate::permission::PermissionMode::FullAccess;
        let full_asker = Arc::new(crate::test_support::ScriptedAsker {
            selected: "deny".into(),
            asked: Mutex::new(Vec::new()),
        });
        asker_slot.install(Some(
            Arc::clone(&full_asker) as Arc<dyn crate::interaction::UserAsker>
        ));
        assert!(
            external::read_external_image_bytes(shot1.to_str().unwrap(), &policy, &cancel).is_ok()
        );
        assert!(
            full_asker.asked.lock().unwrap().is_empty(),
            "FullAccess skips interactive prompt for non-sensitive external images"
        );
        assert!(
            external::read_external_image_bytes(leak.to_str().unwrap(), &policy, &cancel).is_err(),
            "sensitive directories (.ssh) stay blocked even in FullAccess"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
