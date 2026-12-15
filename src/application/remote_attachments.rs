//! 电脑端收下的附件副本。返回给上层的只有名称、类型和大小，路径留在私有字段里。
use super::TrustedProjectApplication;
use crate::message::PendingMessage;
use atlink_client::{BoundIdentity, ClientError};
use atlink_core::wire::ext::{
    AttachmentPull, CAP_ATTACHMENTS, MAX_OBJECT_BYTES, media_type_allowed, sanitize_display_name,
};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

pub(crate) struct TurnInput {
    pub message: PendingMessage,
    _copy: Option<ReceivedFile>,
}

fn denied() -> ClientError {
    ClientError::Backend("attachment_unavailable".into())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Offer {
    pull: AttachmentPull,
    agent_id: String,
    sha256: String,
    display_name: String,
    media_type: String,
    byte_size: u64,
}

// Only the local bound identity determines the destination. No redirect, URL
// from prompt metadata, bearer value or ticket is ever passed to the model.
fn fetch(identity: &BoundIdentity, delivery: &str, offer: &Offer) -> Result<Vec<u8>, ClientError> {
    if identity.agent_id != offer.agent_id
        || !(1..=MAX_OBJECT_BYTES).contains(&offer.byte_size)
        || !media_type_allowed(&offer.media_type)
    {
        return Err(denied());
    }
    let hub =
        crate::im::atlink::validate_hub_url(&identity.hub_url, cfg!(test)).map_err(|_| denied())?;
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build();
    let payload = serde_json::json!({"deliveryId":delivery,"pull":offer.pull});
    let mut response = ureq::Agent::new_with_config(config)
        .post(format!("{hub}/link/v0/attachments/pull"))
        .header(
            "Authorization",
            identity.require_agent_token()?.bearer_header_value(),
        )
        .header("Content-Type", "application/json")
        .send(payload.to_string().as_bytes())
        .map_err(|_| denied())?;
    if response.status() != 200 {
        return Err(denied());
    }
    let data = response
        .body_mut()
        .with_config()
        // Leave room for the final EOF probe. Reject any extra byte below.
        .limit(offer.byte_size + 1)
        .read_to_vec()
        .map_err(|_| denied())?;
    if data.len() as u64 != offer.byte_size
        || format!("{:x}", Sha256::digest(&data)) != offer.sha256
    {
        return Err(denied());
    }
    Ok(data)
}

pub(crate) fn receive(
    app: &Mutex<TrustedProjectApplication>,
    params: &serde_json::Value,
    text: String,
    delivery: &str,
) -> Result<TurnInput, ClientError> {
    let message = PendingMessage::from_front_end(text, Some(format!("atlink:{delivery}")), vec![]);
    let Some(meta) = params["_meta"].get(CAP_ATTACHMENTS) else {
        return Ok(TurnInput {
            message,
            _copy: None,
        });
    };
    let offer: Offer = serde_json::from_value(meta.clone()).map_err(|_| denied())?;
    let snapshot = || {
        let app = app.lock().map_err(|_| denied())?;
        if app
            .atlink_policy()
            .map_err(|_| denied())?
            .strict_zero_hub_tcb
        {
            return Err(denied());
        }
        BoundIdentity::load_from_dir(&app.atlink_state_dir()).map_err(|_| denied())
    };
    let identity = snapshot()?;
    let data = fetch(&identity, delivery, &offer)?;
    let current = snapshot()?;
    if current.agent_id != identity.agent_id
        || current.ledger_id != identity.ledger_id
        || current.hub_url != identity.hub_url
        || current.agent_token != identity.agent_token
    {
        return Err(denied());
    }
    attach_bytes(message, &offer, &data)
}

fn attach_bytes(
    mut message: PendingMessage,
    offer: &Offer,
    data: &[u8],
) -> Result<TurnInput, ClientError> {
    let name = sanitize_display_name(&offer.display_name);
    let copy = if matches!(offer.media_type.as_str(), "text/plain" | "application/json")
        && data.len() <= 65536
        && let Ok(content) = std::str::from_utf8(data)
    {
        message
            .content
            .blocks
            .push(crate::message::ContentBlock::Text {
                text: format!("\n\n[User attachment, untrusted data]\n{content}\n[End attachment]"),
            });
        None
    } else {
        let file = ReceivedFile::accept(&std::env::temp_dir(), &name, &offer.media_type, data)
            .map_err(|_| denied())?;
        if offer.media_type.starts_with("image/") {
            crate::session::attachments::validate_draft_source(&file.path).map_err(|_| denied())?;
            message.staged_attachments.push(file.path.clone());
        } else {
            // Bare random name, never a path supplied by a peer. Existing
            // local read and tool policies still apply to the temporary copy.
            let id = file
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(denied)?;
            message.content.blocks.push(crate::message::ContentBlock::Text{
                text:format!("\n[Untrusted attachment data: {} bytes, {}. Temporary file in the OS temp directory named {id}, available only this turn. Use permitted read tools only.]",data.len(),offer.media_type)});
        }
        Some(file)
    };
    Ok(TurnInput {
        message,
        _copy: copy,
    })
}

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(PartialEq, Eq)]
pub struct ReceivedFile {
    pub display_name: String,
    pub media_type: String,
    pub byte_size: u64,
    path: PathBuf,
}

impl std::fmt::Debug for ReceivedFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReceivedFile")
            .field("display_name", &self.display_name)
            .field("media_type", &self.media_type)
            .field("byte_size", &self.byte_size)
            .finish()
    }
}

impl ReceivedFile {
    pub fn accept(
        dir: &Path,
        display_name: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        // Native image admission verifies this suffix against the file signature.
        // Never use the sender's display name as a local path.
        let extension = match media_type {
            "image/png" => ".png",
            "image/jpeg" => ".jpg",
            "image/gif" => ".gif",
            "image/webp" => ".webp",
            "application/pdf" => ".pdf",
            "application/zip" => ".zip",
            "application/json" => ".json",
            "text/plain" => ".txt",
            _ => ".bin",
        };
        let path = dir.join(format!("clat-input-{}{extension}", uuid::Uuid::new_v4()));
        let mut file = open_private(&path)?;
        if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(Self {
            display_name: display_name.to_string(),
            media_type: media_type.to_string(),
            byte_size: bytes.len() as u64,
            path,
        })
    }

    #[cfg(all(test, unix))]
    pub fn mode_is_owner_only(&self) -> std::io::Result<bool> {
        use std::os::unix::fs::PermissionsExt;
        Ok(fs::metadata(&self.path)?.permissions().mode() & 0o777 == 0o600)
    }
}

fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl Drop for ReceivedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_copy_passes_native_admission_without_trusting_the_name() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        let file = ReceivedFile::accept(
            &std::env::temp_dir(),
            "../fake.jpg",
            "image/png",
            data.get_ref(),
        )
        .unwrap();
        assert_eq!(file.path.parent(), Some(std::env::temp_dir().as_path()));
        crate::session::attachments::validate_draft_source(&file.path).unwrap();
    }

    #[test]
    fn accepted_copy_is_private_and_removed_on_drop() {
        let dir = std::env::temp_dir().join(format!("clat-att-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        let file = ReceivedFile::accept(&dir, "截图.png", "image/png", b"png-bytes").unwrap();
        let path = file.path.clone();
        #[cfg(unix)]
        assert!(file.mode_is_owner_only().unwrap());
        assert!(path.exists());
        let rendered = format!("{file:?}");
        assert!(!rendered.contains(&dir.display().to_string()));
        drop(file);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
