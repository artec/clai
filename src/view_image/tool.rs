//! `ViewImageTool` 实现体（从根模块拆出，保持根生产代码占比精简）。

use super::{SCRATCH_PREFIX, ViewImageState, crop, external};
use crate::message::{AttachmentDescriptor, ContentBlock, JournalImage};
use crate::model::CancelToken;
use crate::project::Project;
use crate::session::use_cases::SessionService;
use crate::tool::{Tool, ToolDefinition, ToolEffect, ToolError};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub(crate) struct ViewImageTool {
    sessions: Arc<SessionService>,
    state: Arc<ViewImageState>,
    external: Arc<external::ExternalImagePolicy>,
}

enum SelectedImage {
    Existing(JournalImage),
    RawBytes {
        bytes: Vec<u8>,
        display_name: String,
        source_attachment_id: Option<String>,
    },
}

impl ViewImageTool {
    pub(crate) fn with_external_policy(
        sessions: Arc<SessionService>,
        state: Arc<ViewImageState>,
        external: Arc<external::ExternalImagePolicy>,
    ) -> Self {
        Self {
            sessions,
            state,
            external,
        }
    }

    fn select_source(
        &self,
        arguments: &Value,
        project: &Project,
        cancel: &CancelToken,
    ) -> Result<SelectedImage, ToolError> {
        let attachment_id = arguments.get("attachment_id").and_then(Value::as_str);
        let project_path = arguments
            .get("project_relative_path")
            .and_then(Value::as_str);
        let scratch_ref = arguments.get("run_scratch_ref").and_then(Value::as_str);
        let absolute_path = arguments.get("absolute_path").and_then(Value::as_str);
        if [attachment_id, project_path, scratch_ref, absolute_path]
            .into_iter()
            .flatten()
            .count()
            != 1
        {
            return Err(ToolError::new(
                "view_image requires exactly one of attachment_id, project_relative_path, run_scratch_ref, or absolute_path",
            ));
        }

        if let Some(id) = attachment_id {
            return self
                .sessions
                .resolve_active_attachment(id)
                .map(SelectedImage::Existing)
                .map_err(|error| ToolError::new(format!("view_image: {error}")));
        }
        if let Some(relative) = project_path {
            return self.read_project_relative(relative, project);
        }
        if let Some(abs) = absolute_path {
            let (bytes, display_name) =
                external::read_external_image_bytes(abs, &self.external, cancel)?;
            return Ok(SelectedImage::RawBytes {
                bytes,
                display_name,
                source_attachment_id: None,
            });
        }
        let reference = scratch_ref.expect("one selector was present");
        if !reference.starts_with(SCRATCH_PREFIX) {
            return Err(ToolError::new("view_image: malformed run_scratch_ref"));
        }
        let scratch = self.state.scratch(reference).ok_or_else(|| {
            ToolError::new("view_image: run_scratch_ref is not valid for this run")
        })?;
        Ok(SelectedImage::RawBytes {
            bytes: scratch.bytes,
            display_name: scratch.display_name,
            source_attachment_id: None,
        })
    }

    fn read_project_relative(
        &self,
        relative: &str,
        project: &Project,
    ) -> Result<SelectedImage, ToolError> {
        let relative = Path::new(relative);
        if relative.components().any(|component| {
            matches!(
                component,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )
        }) {
            return Err(ToolError::new(
                "view_image project_relative_path must be project-relative; use absolute_path for external images",
            ));
        }
        let bytes = project
            .read_file_limited(relative, crate::media::MAX_ATTACHMENT_BYTES as usize + 1)
            .map_err(|error| ToolError::new(format!("view_image: {error}")))?
            .ok_or_else(|| ToolError::new("view_image: project image does not exist"))?;
        if bytes.len() as u64 > crate::media::MAX_ATTACHMENT_BYTES {
            return Err(ToolError::new(
                "view_image: project image exceeds the byte limit",
            ));
        }
        let display_name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| ToolError::new("view_image: image path has no UTF-8 file name"))?
            .to_owned();
        Ok(SelectedImage::RawBytes {
            bytes,
            display_name,
            source_attachment_id: None,
        })
    }

    fn load_source_bytes(
        &self,
        selected: SelectedImage,
    ) -> Result<(Vec<u8>, String, Option<String>), ToolError> {
        match selected {
            SelectedImage::RawBytes {
                bytes,
                display_name,
                source_attachment_id,
            } => Ok((bytes, display_name, source_attachment_id)),
            SelectedImage::Existing(image) => {
                let mut reader = self
                    .sessions
                    .open_active_attachment(&image.descriptor.attachment_id)
                    .map_err(|error| ToolError::new(format!("view_image: {error}")))?;
                let mut bytes = Vec::with_capacity(reader.bytes as usize);
                std::io::Read::read_to_end(&mut reader.file, &mut bytes)
                    .map_err(|error| ToolError::new(format!("view_image: {error}")))?;
                let name = image
                    .descriptor
                    .display_name
                    .unwrap_or_else(|| format!("{}.png", image.descriptor.attachment_id));
                Ok((bytes, name, Some(image.descriptor.attachment_id)))
            }
        }
    }
}

impl Tool for ViewImageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "view_image".into(),
            description: "Inspect one PNG, JPEG, or WebP image directly with the active visual model (prefer this over shell/OCR scripts). When small text or dense tables in a full-image preview are hard to read, call view_image with `crop` (default normalized 0..1 coordinates) to zoom into the high-resolution source image. Accepts exactly one of attachment_id, project_relative_path, run_scratch_ref, or absolute_path (external paths outside the project require user approval in Read Only / Project Write and block sensitive directories in all modes).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "attachment_id": {
                        "type": "string",
                        "description": "Opaque image attachment id already reachable from this session"
                    },
                    "project_relative_path": {
                        "type": "string",
                        "description": "Project-relative PNG, JPEG, or WebP path"
                    },
                    "run_scratch_ref": {
                        "type": "string",
                        "description": "Opaque image ref minted by a trusted tool in this run"
                    },
                    "absolute_path": {
                        "type": "string",
                        "description": "Absolute host path to an external PNG, JPEG, or WebP image (asks for approval outside Full Access; sensitive directories are always blocked)"
                    },
                    "crop": {
                        "type": "object",
                        "description": "Optional crop box from the high-resolution source image for zooming into fine text or tables",
                        "properties": {
                            "x": { "type": "number", "description": "Left edge (0..1 when unit=normalized, or pixels)" },
                            "y": { "type": "number", "description": "Top edge (0..1 when unit=normalized, or pixels)" },
                            "width": { "type": "number", "description": "Region width (> 0)" },
                            "height": { "type": "number", "description": "Region height (> 0)" },
                            "unit": { "type": "string", "enum": ["normalized", "pixels"], "default": "normalized" }
                        },
                        "required": ["x", "y", "width", "height"],
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            }),
            effect: ToolEffect::Read,
            strict: false,
        }
    }

    fn invoke(
        &self,
        arguments: &Value,
        project: &Project,
        cancel: &CancelToken,
    ) -> Result<Value, ToolError> {
        if cancel.is_cancelled() {
            return Err(ToolError::new("view_image cancelled"));
        }
        let crop_spec = crop::parse_crop_spec(arguments)?;
        let selected = self.select_source(arguments, project, cancel)?;
        let (image, crop_json) = if let Some(spec) = crop_spec {
            let (source_bytes, source_name, source_id) = self.load_source_bytes(selected)?;
            let cropped = crop::apply_crop_to_bytes(&source_bytes, &source_name, &spec)?;
            let imported = self
                .sessions
                .import_attachment_bytes(&cropped.bytes, &cropped.display_name)
                .map_err(|error| ToolError::new(format!("view_image: {error}")))?;
            let (px, py, pw, ph) = cropped.pixel_rect;
            let (sw, sh) = cropped.source_dims;
            let mut info = json!({
                "x": px,
                "y": py,
                "width": pw,
                "height": ph,
                "source_width": sw,
                "source_height": sh,
                "summary": cropped.summary,
            });
            if let Some(id) = source_id {
                info["source_attachment_id"] = Value::String(id);
            }
            (imported, Some(info))
        } else {
            let image = match selected {
                SelectedImage::Existing(existing) => existing,
                SelectedImage::RawBytes {
                    bytes,
                    display_name,
                    ..
                } => self
                    .sessions
                    .import_attachment_bytes(&bytes, &display_name)
                    .map_err(|error| ToolError::new(format!("view_image: {error}")))?,
            };
            (image, None)
        };
        self.state.remember(image.clone())?;
        let mut response = json!({
            "viewed": true,
            "attachment": image.descriptor,
            "note": "image attached to this tool result"
        });
        if let Some(crop_info) = crop_json {
            response["crop"] = crop_info;
        }
        Ok(response)
    }

    fn result_blocks(&self, output: &Value) -> Vec<ContentBlock> {
        output
            .get("attachment")
            .cloned()
            .and_then(|value| serde_json::from_value::<AttachmentDescriptor>(value).ok())
            .map(|attachment| vec![ContentBlock::Image { attachment }])
            .unwrap_or_default()
    }
}
