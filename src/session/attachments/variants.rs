//! 请求侧图片预览变体缓存（INV-MMU4；履行 `docs/research/mm-image-variant-projection.md`）。
//!
//! 职责：
//! - 小图（已满足 `preview_max_long_edge`、`max_bytes` 与 `media_types`）零拷贝直通原 blob；
//! - 超出预览边长或字节上限的高清原图按路由策略确定性缩图并缓存至
//!   `<session>/attachments/variants/<variant_key>`（singleflight、原子写、no-follow 读、
//!   单会话 128 MiB / 全局 1 GiB 有界 LRU）。

use super::{
    ATTACHMENT_ENCODER_VERSION, MAX_NORMALIZED_SINGLE_BYTES, Normalized, content_address_matches,
    decoder_limits, digest_hex, encode_bounded_image, open_private_regular_file_no_follow,
};
use crate::model::ImageRequestPolicy;
use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime};

/// 单会话变体缓存容量上限（128 MiB）。
pub(crate) const MAX_SESSION_VARIANT_CACHE_BYTES: u64 = 128 * 1024 * 1024;
/// 跨会话全局变体缓存容量上限（1 GiB）。
pub(crate) const MAX_GLOBAL_VARIANT_CACHE_BYTES: u64 = 1024 * 1024 * 1024;
/// 变体缓存临时文件孤儿清理 TTL（1 小时）。
const STAGING_ORPHAN_TTL: Duration = Duration::from_secs(60 * 60);

/// 供三协议适配器与句柄格式化共用的已就绪请求图片。
#[derive(Clone, Debug)]
pub(crate) struct PreparedRequestImage {
    pub media_type: String,
    pub bytes: Vec<u8>,
    pub stored_width: u64,
    pub stored_height: u64,
    pub sent_width: u64,
    pub sent_height: u64,
    pub resized: bool,
}

type SingleflightMap = HashMap<(PathBuf, String), Weak<Mutex<()>>>;

fn singleflight_lock(key: &(PathBuf, String)) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<SingleflightMap>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("variant singleflight registry");
    map.retain(|_, lock| lock.strong_count() > 0);
    if let Some(existing) = map.get(key).and_then(Weak::upgrade) {
        return existing;
    }
    let created = Arc::new(Mutex::new(()));
    map.insert(key.clone(), Arc::downgrade(&created));
    created
}

fn variant_cache_key(attachment_id: &str, policy: &ImageRequestPolicy) -> String {
    let mut sorted_media = policy.media_types.clone();
    sorted_media.sort();
    let material = format!(
        "v1|{}|{}|{}|{}|{}",
        ATTACHMENT_ENCODER_VERSION,
        attachment_id,
        policy.preview_max_long_edge,
        policy.max_bytes,
        sorted_media.join(",")
    );
    digest_hex(material.as_bytes())
}

/// 若路径位于 `<attachments_root>/blobs/<64hex>`，返回 `(attachments_root, attachment_id)`。
fn session_blob_parts(path: &Path) -> Option<(PathBuf, String)> {
    let name = path.file_name()?.to_str()?;
    if name.len() != 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let blobs_dir = path.parent()?;
    if blobs_dir.file_name().and_then(|n| n.to_str()) != Some("blobs") {
        return None;
    }
    let attachments_root = blobs_dir.parent()?.to_path_buf();
    Some((attachments_root, name.to_owned()))
}

fn read_source_verified(path: &Path, media_type: &str, read_cap: u64) -> Option<Vec<u8>> {
    let (file, metadata) = open_private_regular_file_no_follow(path).ok()?;
    if metadata.len() == 0 || metadata.len() > read_cap {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(read_cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != metadata.len()
        || !content_address_matches(path, &bytes)
        || !crate::media::media_type_matches_bytes(media_type, &bytes)
    {
        return None;
    }
    Some(bytes)
}

fn decode_source(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decoder_limits());
    reader.decode().ok()
}

fn build_preview_normalized(
    source_bytes: &[u8],
    policy: &ImageRequestPolicy,
) -> Option<Normalized> {
    if policy.max_bytes < 512 {
        return None;
    }
    let allow_png = policy.media_types.iter().any(|m| m == "image/png");
    let allow_jpeg = policy.media_types.iter().any(|m| m == "image/jpeg");
    if !allow_png && !allow_jpeg {
        return None;
    }
    let decoded = decode_source(source_bytes)?;
    let max_edge = policy.preview_max_long_edge.max(super::MIN_LONG_EDGE);
    let max_bytes = usize::try_from(policy.max_bytes).unwrap_or(usize::MAX);
    encode_bounded_image(decoded, max_edge, max_bytes, 85, allow_png, allow_jpeg).ok()
}

fn detect_variant_media_type(bytes: &[u8], policy: &ImageRequestPolicy) -> Option<&'static str> {
    if crate::media::media_type_matches_bytes("image/png", bytes)
        && policy.media_types.iter().any(|m| m == "image/png")
    {
        Some("image/png")
    } else if crate::media::media_type_matches_bytes("image/jpeg", bytes)
        && policy.media_types.iter().any(|m| m == "image/jpeg")
    {
        Some("image/jpeg")
    } else {
        None
    }
}

fn try_read_cached_variant(
    variant_path: &Path,
    policy: &ImageRequestPolicy,
) -> Option<(String, Vec<u8>, u64, u64)> {
    let (file, metadata) = open_private_regular_file_no_follow(variant_path).ok()?;
    if metadata.len() == 0 || metadata.len() > policy.max_bytes {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(policy.max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != metadata.len() {
        return None;
    }
    let media_type = detect_variant_media_type(&bytes, policy)?;
    let (w, h) = crate::media::image_dimensions_bytes(&bytes)?;
    if w.max(h) > u64::from(policy.preview_max_long_edge) {
        return None;
    }
    Some((media_type.to_owned(), bytes, w, h))
}

fn write_variant_atomic(variants_dir: &Path, key: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(variants_dir)?;
    let staging_name = format!(".tmp-{key}-{}", uuid::Uuid::new_v4().simple());
    let staging_path = variants_dir.join(&staging_name);
    let target_path = variants_dir.join(key);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&staging_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = std::fs::remove_file(&staging_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&staging_path, &target_path) {
        let _ = std::fs::remove_file(&staging_path);
        if target_path.is_file() {
            return Ok(());
        }
        return Err(error);
    }
    Ok(())
}

/// 清理单个会话的 `variants/` 目录：删除超时 staging 文件并按 mtime LRU 裁剪到上限以内。
pub(crate) fn sweep_session_variants(attachments_root: &Path) {
    let variants_dir = attachments_root.join("variants");
    let _ = enforce_dir_lru(
        &variants_dir,
        MAX_SESSION_VARIANT_CACHE_BYTES,
        SystemTime::now(),
    );
    if let Some(sessions_root) = attachments_root
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    {
        enforce_global_variant_lru(sessions_root, MAX_GLOBAL_VARIANT_CACHE_BYTES);
    }
}

fn enforce_dir_lru(variants_dir: &Path, limit: u64, now: SystemTime) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(variants_dir) else {
        return Ok(());
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let is_tmp = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with(".tmp-"));
        if is_tmp {
            if now.duration_since(modified).unwrap_or_default() > STAGING_ORPHAN_TTL {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        total = total.saturating_add(meta.len());
        files.push((path, meta.len(), modified));
    }
    if total <= limit {
        return Ok(());
    }
    files.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

fn enforce_global_variant_lru(sessions_root: &Path, limit: u64) {
    let Ok(projects) = std::fs::read_dir(sessions_root) else {
        return;
    };
    let mut all: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for project in projects.flatten() {
        let Ok(sessions) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            let variants = session.path().join("attachments").join("variants");
            let Ok(entries) = std::fs::read_dir(&variants) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with(".tmp-"))
                {
                    continue;
                }
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    total = total.saturating_add(meta.len());
                    all.push((path, meta.len(), modified));
                }
            }
        }
    }
    if total <= limit {
        return;
    }
    all.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in all {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 准备发往模型提供商的最终图片字节：
/// - 满足路由策略的小图零拷贝直通原 blob；
/// - 超出预览边长或单图字节上限的高清原图按需生成并命中磁盘变体缓存。
pub(crate) fn prepare_request_image(
    path: &str,
    media_type: &str,
    policy: &ImageRequestPolicy,
) -> Option<PreparedRequestImage> {
    if !policy
        .media_types
        .iter()
        .any(|allowed| allowed == media_type)
    {
        return None;
    }
    let path_ref = Path::new(path);
    let read_cap = (MAX_NORMALIZED_SINGLE_BYTES as u64).max(policy.max_bytes);
    let source_bytes = read_source_verified(path_ref, media_type, read_cap)?;
    let Some((stored_w, stored_h)) = crate::media::image_dimensions_bytes(&source_bytes) else {
        // 无法解析头尺寸时严格按字节上限判定，避免放行非法头图片。
        if source_bytes.len() as u64 > policy.max_bytes {
            return None;
        }
        return Some(PreparedRequestImage {
            media_type: media_type.to_owned(),
            bytes: source_bytes,
            stored_width: 0,
            stored_height: 0,
            sent_width: 0,
            sent_height: 0,
            resized: false,
        });
    };
    let preview_cap = u64::from(policy.preview_max_long_edge);
    if source_bytes.len() as u64 <= policy.max_bytes && stored_w.max(stored_h) <= preview_cap {
        return Some(PreparedRequestImage {
            media_type: media_type.to_owned(),
            bytes: source_bytes,
            stored_width: stored_w,
            stored_height: stored_h,
            sent_width: stored_w,
            sent_height: stored_h,
            resized: false,
        });
    }
    resolve_or_encode_variant(path_ref, &source_bytes, stored_w, stored_h, policy)
}

fn resolve_or_encode_variant(
    path_ref: &Path,
    source_bytes: &[u8],
    stored_w: u64,
    stored_h: u64,
    policy: &ImageRequestPolicy,
) -> Option<PreparedRequestImage> {
    let Some((attachments_root, attachment_id)) = session_blob_parts(path_ref) else {
        let normalized = build_preview_normalized(source_bytes, policy)?;
        let resized = normalized.width != stored_w || normalized.height != stored_h;
        return Some(PreparedRequestImage {
            media_type: normalized.media_type.to_owned(),
            bytes: normalized.bytes,
            stored_width: stored_w,
            stored_height: stored_h,
            sent_width: normalized.width,
            sent_height: normalized.height,
            resized,
        });
    };
    let key = variant_cache_key(&attachment_id, policy);
    let variants_dir = attachments_root.join("variants");
    let variant_path = variants_dir.join(&key);
    let lock = singleflight_lock(&(attachments_root.clone(), key.clone()));
    let _guard = lock.lock().ok()?;
    if let Some((media_type, bytes, sent_w, sent_h)) =
        try_read_cached_variant(&variant_path, policy)
    {
        return Some(PreparedRequestImage {
            media_type,
            bytes,
            stored_width: stored_w,
            stored_height: stored_h,
            sent_width: sent_w,
            sent_height: sent_h,
            resized: sent_w != stored_w || sent_h != stored_h,
        });
    }
    let normalized = build_preview_normalized(source_bytes, policy)?;
    let _ = write_variant_atomic(&variants_dir, &key, &normalized.bytes);
    sweep_session_variants(&attachments_root);
    Some(PreparedRequestImage {
        media_type: normalized.media_type.to_owned(),
        bytes: normalized.bytes,
        stored_width: stored_w,
        stored_height: stored_h,
        sent_width: normalized.width,
        sent_height: normalized.height,
        resized: normalized.width != stored_w || normalized.height != stored_h,
    })
}

/// 纯尺寸推导：预测在给定 `preview_max_long_edge` 下图片实际发往模型的宽高，
/// 供 `model/context.rs` 在预检估算视觉 token 时与实际发送预览变体保持同口径（MM-I7）。
pub(crate) fn preview_dimensions(
    width: u64,
    height: u64,
    preview_max_long_edge: u32,
) -> (u64, u64) {
    let cap = u64::from(preview_max_long_edge.max(1));
    let long = width.max(height);
    if long == 0 || long <= cap {
        return (width, height);
    }
    if width >= height {
        let h = ((height as f64) * (cap as f64) / (width as f64))
            .round()
            .max(1.0) as u64;
        (cap, h)
    } else {
        let w = ((width as f64) * (cap as f64) / (height as f64))
            .round()
            .max(1.0) as u64;
        (w, cap)
    }
}
