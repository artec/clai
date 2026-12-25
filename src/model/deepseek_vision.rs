//! DeepSeek v41 soft vision token estimator (L2 model-family layer).
//!
//! Mirrors DSH `packages/llm/llm-deepseek/src/image-tokens.ts`:
//! 14-pixel patch grid, 3:1 per-axis downsampling, 544×544 pixel floor,
//! and 1024-token per-image cap. Applies to every route tagged with
//! `ModelFamily::DeepSeek` (official + third-party hosted + custom) without
//! depending on DeepSeek Files API. Reported provider usage remains
//! authoritative.

use super::ModelFamily;
use std::path::Path;

const PATCH_SIZE: u64 = 14;
const DOWNSAMPLE_RATIO: u64 = 3;
const MAX_IMAGE_TOKENS: u64 = 1024;
const MIN_PIXELS: u64 = 544 * 544;
const CELL_SIZE: u64 = PATCH_SIZE * DOWNSAMPLE_RATIO;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GridResize {
    grid_height: u64,
    grid_width: u64,
    best_height: u64,
    best_width: u64,
    num_tokens: u64,
}

fn grid_tokens(grid_height: u64, grid_width: u64) -> u64 {
    grid_height * (grid_width + 1) + 2
}

fn grid_cells(padded_length: u64) -> u64 {
    (padded_length / PATCH_SIZE).div_ceil(DOWNSAMPLE_RATIO)
}

fn solve_resize_ratio(height: u64, width: u64, budget: u64) -> GridResize {
    let h = height as f64;
    let w = width as f64;
    let aspect = h / w;
    let ideal_grid_width = (((budget - 2) as f64) / aspect + 0.25).sqrt() - 0.5;
    let ideal_grid_height = ideal_grid_width * aspect;
    let (best_width, best_height) = if ideal_grid_width < 1.0 {
        let solved_w = 1u64;
        let solved_h = (budget - 2) / (solved_w + 1);
        (solved_w * CELL_SIZE, solved_h * CELL_SIZE)
    } else if ideal_grid_height < 1.0 {
        let solved_h = 1u64;
        let solved_w = (budget - 2) / solved_h - 1;
        (solved_w * CELL_SIZE, solved_h * CELL_SIZE)
    } else {
        let solved_w = ideal_grid_width.trunc() as u64;
        let solved_h = ideal_grid_height.trunc() as u64;
        let scale = ((solved_w * CELL_SIZE) as f64 / w).min((solved_h * CELL_SIZE) as f64 / h);
        let bw = ((w * scale / PATCH_SIZE as f64).trunc() as u64) * PATCH_SIZE;
        let bh = ((h * scale / PATCH_SIZE as f64).trunc() as u64) * PATCH_SIZE;
        (bw.max(PATCH_SIZE), bh.max(PATCH_SIZE))
    };
    let grid_height = grid_cells(best_height);
    let grid_width = grid_cells(best_width);
    GridResize {
        grid_height,
        grid_width,
        best_height,
        best_width,
        num_tokens: grid_tokens(grid_height, grid_width),
    }
}

fn safe_resize(height: u64, width: u64, padded_height: u64, padded_width: u64) -> GridResize {
    let grid_height = grid_cells(padded_height);
    let grid_width = grid_cells(padded_width);
    let direct = GridResize {
        grid_height,
        grid_width,
        best_height: padded_height,
        best_width: padded_width,
        num_tokens: grid_tokens(grid_height, grid_width),
    };
    if direct.num_tokens <= MAX_IMAGE_TOKENS {
        return direct;
    }
    solve_resize_ratio(height, width, MAX_IMAGE_TOKENS)
}

fn resize_once(width: u64, height: u64) -> GridResize {
    let mut scaled_width = width;
    let mut scaled_height = height;
    let pixels = scaled_width.saturating_mul(scaled_height);
    if pixels > 0 && pixels < MIN_PIXELS {
        let scale = (MIN_PIXELS as f64 / pixels as f64).sqrt();
        scaled_width = ((scaled_width as f64) * scale).trunc() as u64;
        scaled_height = ((scaled_height as f64) * scale).trunc() as u64;
    }
    let padded_width = scaled_width.div_ceil(PATCH_SIZE) * PATCH_SIZE;
    let padded_height = scaled_height.div_ceil(PATCH_SIZE) * PATCH_SIZE;
    safe_resize(scaled_height, scaled_width, padded_height, padded_width)
}

/// Published DeepSeek v41 per-image vision token count (capped at 1024).
pub(crate) fn deepseek_image_tokens(width: u64, height: u64) -> u64 {
    if width == 0 || height == 0 {
        return MAX_IMAGE_TOKENS;
    }
    let mut result = resize_once(width, height);
    for _ in 1..10 {
        let next = resize_once(result.best_width, result.best_height);
        if next == result {
            return result.num_tokens.min(MAX_IMAGE_TOKENS);
        }
        result = next;
    }
    result.num_tokens.min(MAX_IMAGE_TOKENS)
}

/// Dimension-only DeepSeek v41 vision estimate; falls back to the 1024-token
/// per-image cap when image dimensions cannot be parsed.
pub(crate) fn estimate_deepseek_image_tokens_from_dimensions(
    dimensions: Option<(u64, u64)>,
) -> u64 {
    match dimensions {
        Some((width, height)) if width > 0 && height > 0 => deepseek_image_tokens(width, height),
        _ => MAX_IMAGE_TOKENS,
    }
}

/// Model-family-aware image token estimator. Non-DeepSeek routes keep CLAT's
/// conservative 512px tile formula untouched (INV-DSF1).
pub(crate) fn estimate_image_tokens_for_family(path: &Path, family: Option<ModelFamily>) -> u64 {
    estimate_image_tokens_for_route(path, family, None)
}

/// Route-aware image token estimator: when `preview_max_long_edge` is set,
/// projects stored high-resolution dimensions to the exact preview dimensions
/// that the request variant cache sends on the wire (MM-I7 / INV-MMU4).
pub(crate) fn estimate_image_tokens_for_route(
    path: &Path,
    family: Option<ModelFamily>,
    preview_max_long_edge: Option<u32>,
) -> u64 {
    let dims = crate::media::image_dimensions(path).map(|(w, h)| match preview_max_long_edge {
        Some(cap) => crate::session::attachments::variants::preview_dimensions(w, h, cap),
        None => (w, h),
    });
    match family {
        Some(ModelFamily::DeepSeek) => estimate_deepseek_image_tokens_from_dimensions(dims),
        None => crate::media::estimate_image_tokens_from_dimensions(dims),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_v41_reference_dimensions_match_dsh_oracle() {
        let cases = [
            (100, 100, 184),
            (544, 544, 184),
            (640, 480, 206),
            (800, 800, 422),
            (1024, 768, 496),
            (1066, 600, 407),
            (1300, 1300, 994),
            (1920, 1080, 968),
            (2000, 2000, 994),
            (5000, 5000, 994),
            (300, 50, 200),
            (8192, 100, 593),
            (16, 8192, 590),
            (9000, 1, 1024),
            (1, 9000, 1024),
            (12, 1123, 380),
            (89, 2076, 254),
        ];
        for (width, height, expected) in cases {
            assert_eq!(
                deepseek_image_tokens(width, height),
                expected,
                "DeepSeek image tokens mismatch for {width}x{height}"
            );
        }
    }

    #[test]
    fn deepseek_v41_caps_every_image_at_1024_and_falls_back_cleanly() {
        for (width, height) in [
            (2000, 2000),
            (5000, 5000),
            (8192, 8192),
            (16, 8192),
            (9000, 1),
            (1, 9000),
        ] {
            assert!(deepseek_image_tokens(width, height) <= 1024);
        }
        assert_eq!(estimate_deepseek_image_tokens_from_dimensions(None), 1024);
        assert_eq!(
            estimate_deepseek_image_tokens_from_dimensions(Some((0, 100))),
            1024
        );
    }
}
