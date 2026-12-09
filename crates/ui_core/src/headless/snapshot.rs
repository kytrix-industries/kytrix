use std::path::Path;

use crate::{
    error::RenderError,
    render::{ImageDiffMetrics, RgbaImage},
};

pub fn save_snapshot_png(image: &RgbaImage, path: impl AsRef<Path>) -> Result<(), RenderError> {
    if let Some(parent) = path.as_ref().parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    image.save_png(path)
}

pub fn load_snapshot_png(path: impl AsRef<Path>) -> Result<RgbaImage, RenderError> {
    let img = image::open(path)
        .map_err(|e| RenderError::Readback(e.to_string().into()))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok(RgbaImage {
        width,
        height,
        pixels: img.into_raw(),
    })
}

pub fn compare_snapshots(
    a: &RgbaImage,
    b: &RgbaImage,
    channel_tolerance: u8,
) -> Result<ImageDiffMetrics, RenderError> {
    a.diff(b, channel_tolerance)
}
