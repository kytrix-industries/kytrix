use std::fmt;

use smol_str::SmolStr;

use crate::{
    math::{LogicalPoint, LogicalRect, dp},
    render::ref_raster::{self, RasterError, RasterStats},
    test_support::{
        app::TestApp,
        snapshot::{
            GoldenError, SnapshotCase, SnapshotDiff, SnapshotError, SnapshotImage, Tolerance,
            compare, mount,
        },
    },
    window::{Window, WindowOptions},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceStats {
    pub draw_ops: u32,
    pub quads: u32,
    pub shadows: u32,
    pub clipped_primitives: u32,
    pub rect_clip_items: u32,
    pub rounded_clip_items: u32,
    pub max_clip_depth: u32,
}

pub struct ReferenceImage {
    pub image: SnapshotImage,
    pub stats: ReferenceStats,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReferenceError {
    Frame { detail: SmolStr },
    Snapshot(SnapshotError),
    InlineWindow { detail: SmolStr },
    GlyphRun { op: u32 },
    Geometry { op: u32 },
    Image { instance: u32 },
    Gradient { instance: u32 },
    UnsupportedKind { kind: u32, instance: u32 },
    Layer { op: u32 },
    MissingInstance { instance: u32 },
}

impl fmt::Display for ReferenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame { detail } => write!(formatter, "reference frame failed: {detail}"),
            Self::Snapshot(error) => write!(formatter, "reference readback failed: {error:?}"),
            Self::InlineWindow { detail } => {
                write!(formatter, "reference needs an inline window: {detail}")
            }
            Self::GlyphRun { op } => write!(formatter, "op {op} draws a glyph run"),
            Self::Geometry { op } => write!(formatter, "op {op} draws geometry"),
            Self::Image { instance } => write!(formatter, "instance {instance} draws an image"),
            Self::Gradient { instance } => {
                write!(formatter, "instance {instance} draws a gradient quad")
            }
            Self::UnsupportedKind { kind, instance } => {
                write!(formatter, "instance {instance} has unsupported kind {kind}")
            }
            Self::Layer { op } => write!(formatter, "op {op} belongs to a composite layer"),
            Self::MissingInstance { instance } => {
                write!(formatter, "op range names missing instance {instance}")
            }
        }
    }
}

impl From<RasterError> for ReferenceError {
    fn from(error: RasterError) -> Self {
        match error {
            RasterError::GlyphRun { op } => Self::GlyphRun { op },
            RasterError::Geometry { op } => Self::Geometry { op },
            RasterError::Image { instance } => Self::Image { instance },
            RasterError::Gradient { instance } => Self::Gradient { instance },
            RasterError::UnsupportedKind { kind, instance } => {
                Self::UnsupportedKind { kind, instance }
            }
            RasterError::Layer { op } => Self::Layer { op },
            RasterError::MissingInstance { instance } => Self::MissingInstance { instance },
        }
    }
}

pub struct ReferenceCapture {
    pub reference: ReferenceImage,
    pub gpu: SnapshotImage,
}

impl ReferenceCapture {
    pub fn diff(&self) -> Result<SnapshotDiff, GoldenError> {
        compare(&self.reference.image, &self.gpu, Tolerance::ONE_LSB)
    }

    pub fn golden_diff(&self, case: SnapshotCase) -> Result<Option<SnapshotDiff>, GoldenError> {
        let path = case.golden_path();
        if !path.exists() {
            return Ok(None);
        }
        let golden = SnapshotImage::load_png(&path)?;
        compare(&self.reference.image, &golden, Tolerance::ONE_LSB).map(Some)
    }
}

pub fn reference(case: SnapshotCase) -> Result<ReferenceImage, ReferenceError> {
    let app = mounted_app(case)?;
    render_reference(&app)
}

pub fn capture(case: SnapshotCase) -> Result<ReferenceCapture, ReferenceError> {
    let app = mounted_app(case)?;
    capture_app(&app)
}

pub fn capture_app(app: &TestApp) -> Result<ReferenceCapture, ReferenceError> {
    let gpu = app.read_pixels().map_err(ReferenceError::Snapshot)?;
    let reference = render_reference(app)?;
    Ok(ReferenceCapture { reference, gpu })
}

pub fn render_reference(app: &TestApp) -> Result<ReferenceImage, ReferenceError> {
    let window = app
        .app()
        .window(app.window_id())
        .ok_or_else(|| ReferenceError::InlineWindow {
            detail: SmolStr::new_static("the TestApp window was closed"),
        })?;
    let surface = covering_surface(window);
    let buffer = window
        .instance_buffer()
        .ok_or_else(|| ReferenceError::InlineWindow {
            detail: SmolStr::new_static("the TestApp window is not inline"),
        })?;
    let palettes = window.tree().chains().palette_payload();
    let raster =
        ref_raster::rasterize(buffer, palettes.as_ref(), surface).map_err(ReferenceError::from)?;
    Ok(ReferenceImage {
        image: SnapshotImage {
            width: raster.width,
            height: raster.height,
            rgba8: raster.rgba8,
        },
        stats: reference_stats(raster.stats),
    })
}

fn reference_stats(stats: RasterStats) -> ReferenceStats {
    ReferenceStats {
        draw_ops: stats.draw_ops,
        quads: stats.quads,
        shadows: stats.shadows,
        clipped_primitives: stats.clipped_primitives,
        rect_clip_items: stats.rect_clip_items,
        rounded_clip_items: stats.rounded_clip_items,
        max_clip_depth: stats.max_clip_depth,
    }
}

fn mounted_app(case: SnapshotCase) -> Result<TestApp, ReferenceError> {
    let mut app = TestApp::with_options(WindowOptions {
        title: SmolStr::new_static("kytrix reference"),
        size: case.size,
        ..WindowOptions::default()
    });
    app.set_dpr(case.scale);
    mount(&mut app, case.scene, case.theme);
    app.drain().map_err(|error| ReferenceError::Frame {
        detail: SmolStr::new(error.to_string()),
    })?;
    Ok(app)
}

fn covering_surface(window: &Window) -> (u32, u32) {
    let surface =
        window
            .device_pixel_ratio()
            .to_covering_device_rect(LogicalRect::from_origin_size(
                LogicalPoint::ZERO,
                window.size(),
            ));
    let width = surface.width().max(dp(1)).value();
    let height = surface.height().max(dp(1)).value();
    (width as u32, height as u32)
}
