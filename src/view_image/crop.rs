//! `view_image` 原生局部裁剪放大（INV-MMU5）。
//!
//! 始终从高清持久源图（而非缩小后的预览图）解码并裁剪指定区域，
//! 默认采用与预览缩放无关的归一化坐标 `[0.0, 1.0]`，同时兼容精确像素坐标。

use crate::tool::ToolError;
use serde_json::Value;

/// 允许的最小有效裁片边长（像素），避免无意义 1px 碎片。
const MIN_CROP_EDGE_PX: u32 = 16;
/// 归一化边界微小浮点容差（如 1.0005 视为贴边）。
const NORMALIZED_EDGE_EPSILON: f64 = 1e-3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CropUnit {
    Normalized,
    Pixels,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CropSpec {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub unit: CropUnit,
}

#[derive(Debug)]
pub(super) struct CroppedImage {
    pub bytes: Vec<u8>,
    pub display_name: String,
    pub pixel_rect: (u32, u32, u32, u32),
    pub source_dims: (u32, u32),
    pub summary: String,
}

pub(super) fn parse_crop_spec(arguments: &Value) -> Result<Option<CropSpec>, ToolError> {
    let Some(crop) = arguments.get("crop") else {
        return Ok(None);
    };
    if crop.is_null() {
        return Ok(None);
    }
    let obj = crop
        .as_object()
        .ok_or_else(|| ToolError::new("view_image: `crop` must be an object"))?;
    let x = required_finite(obj, "x")?;
    let y = required_finite(obj, "y")?;
    let width = required_finite(obj, "width")?;
    let height = required_finite(obj, "height")?;
    if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 {
        return Err(ToolError::new(
            "view_image: `crop` requires x >= 0, y >= 0, width > 0, height > 0",
        ));
    }
    let unit = match obj.get("unit").and_then(Value::as_str) {
        None | Some("normalized") => CropUnit::Normalized,
        Some("pixels") => CropUnit::Pixels,
        Some(other) => {
            return Err(ToolError::new(format!(
                "view_image: unsupported crop unit `{other}` (expected `normalized` or `pixels`)"
            )));
        }
    };
    Ok(Some(CropSpec {
        x,
        y,
        width,
        height,
        unit,
    }))
}

fn required_finite(obj: &serde_json::Map<String, Value>, key: &str) -> Result<f64, ToolError> {
    let value = obj
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| ToolError::new(format!("view_image: crop.{key} must be a finite number")))?;
    if !value.is_finite() {
        return Err(ToolError::new(format!(
            "view_image: crop.{key} must be a finite number"
        )));
    }
    Ok(value)
}

fn resolve_pixel_rect(
    spec: &CropSpec,
    source_w: u32,
    source_h: u32,
) -> Result<(u32, u32, u32, u32), ToolError> {
    let (x0, y0, x1, y1) = match spec.unit {
        CropUnit::Normalized => {
            if spec.x >= 1.0 || spec.y >= 1.0 {
                return Err(ToolError::new(format!(
                    "view_image: normalized crop origin ({}, {}) is outside [0, 1) (source is {source_w}x{source_h}px)",
                    spec.x, spec.y
                )));
            }
            if spec.x + spec.width > 1.0 + NORMALIZED_EDGE_EPSILON
                || spec.y + spec.height > 1.0 + NORMALIZED_EDGE_EPSILON
            {
                return Err(ToolError::new(format!(
                    "view_image: normalized crop box exceeds [0, 1] bounds (source is {source_w}x{source_h}px)"
                )));
            }
            let x0 = (spec.x * source_w as f64).floor() as u32;
            let y0 = (spec.y * source_h as f64).floor() as u32;
            let x1 = ((spec.x + spec.width).min(1.0) * source_w as f64).ceil() as u32;
            let y1 = ((spec.y + spec.height).min(1.0) * source_h as f64).ceil() as u32;
            (x0, y0, x1.min(source_w), y1.min(source_h))
        }
        CropUnit::Pixels => {
            if spec.x >= source_w as f64 || spec.y >= source_h as f64 {
                return Err(ToolError::new(format!(
                    "view_image: pixel crop origin ({}, {}) is outside source dimensions {source_w}x{source_h}px",
                    spec.x, spec.y
                )));
            }
            let x0 = spec.x.floor() as u32;
            let y0 = spec.y.floor() as u32;
            let x1 = (spec.x + spec.width).ceil().min(source_w as f64) as u32;
            let y1 = (spec.y + spec.height).ceil().min(source_h as f64) as u32;
            (x0, y0, x1, y1)
        }
    };
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    let min_w = MIN_CROP_EDGE_PX.min(source_w);
    let min_h = MIN_CROP_EDGE_PX.min(source_h);
    if w < min_w || h < min_h {
        return Err(ToolError::new(format!(
            "view_image: cropped region {w}x{h}px is too small (minimum {min_w}x{min_h}px on {source_w}x{source_h}px source)"
        )));
    }
    Ok((x0, y0, w, h))
}

fn decode_oriented(bytes: &[u8]) -> Result<image::DynamicImage, ToolError> {
    use image::ImageDecoder as _;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(96 * 1024 * 1024);

    let mut head_reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| ToolError::new(format!("view_image: crop decode failed: {error}")))?;
    head_reader.limits(limits.clone());
    let orientation = head_reader
        .into_decoder()
        .and_then(|mut decoder| decoder.orientation())
        .unwrap_or(image::metadata::Orientation::NoTransforms);

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| ToolError::new(format!("view_image: crop decode failed: {error}")))?;
    reader.limits(limits);
    let mut decoded = reader
        .decode()
        .map_err(|error| ToolError::new(format!("view_image: crop decode failed: {error}")))?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

fn cropped_display_name(source_name: &str) -> String {
    let base = source_name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("image");
    let stem = base
        .rsplit_once('.')
        .map_or(base, |(stem, _)| stem)
        .chars()
        .take(120)
        .collect::<String>();
    let stem = if stem.is_empty() { "image" } else { &stem };
    format!("{stem}-crop.png")
}

/// 从高清源图字节精确裁剪目标区域并编码为 PNG，供 `AttachmentStore` 正常发布。
pub(super) fn apply_crop_to_bytes(
    source_bytes: &[u8],
    source_display_name: &str,
    spec: &CropSpec,
) -> Result<CroppedImage, ToolError> {
    let decoded = decode_oriented(source_bytes)?;
    let (source_w, source_h) = (decoded.width(), decoded.height());
    if source_w == 0 || source_h == 0 {
        return Err(ToolError::new("view_image: source image has empty canvas"));
    }
    let (px, py, pw, ph) = resolve_pixel_rect(spec, source_w, source_h)?;
    let cropped = decoded.crop_imm(px, py, pw, ph);
    let mut out = Vec::new();
    cropped
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|error| ToolError::new(format!("view_image: crop encode failed: {error}")))?;
    let x1 = px.saturating_add(pw);
    let y1 = py.saturating_add(ph);
    let summary = format!("[{px}..{x1}, {py}..{y1}] of {source_w}x{source_h}px");
    Ok(CroppedImage {
        bytes: out,
        display_name: cropped_display_name(source_display_name),
        pixel_rect: (px, py, pw, ph),
        source_dims: (source_w, source_h),
        summary,
    })
}
