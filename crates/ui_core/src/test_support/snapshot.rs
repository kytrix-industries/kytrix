use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, image::ImageFit},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Border, Gradient, GradientKind, Image},
        style::{Clip, PaintSpec, ShadowSpec, Shadows, Style},
        style_builder::StyleBuilder,
    },
    test_support::app::TestApp,
    text::{TextOverflow, TextStylePatch},
    window::WindowOptions,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotCase {
    pub scene: SnapshotScene,
    pub theme: SnapshotTheme,
    pub size: LogicalSize,
    pub scale: DevicePixelRatio,
}

impl Default for SnapshotCase {
    fn default() -> Self {
        Self {
            scene: SnapshotScene::Shapes,
            theme: SnapshotTheme::Light,
            size: LogicalSize::new(px(800.0), px(600.0)),
            scale: DevicePixelRatio::ONE,
        }
    }
}

impl SnapshotCase {
    #[must_use]
    pub fn golden_name(&self) -> SmolStr {
        format_smolstr!(
            "{}_{}_{}",
            self.scene.token(),
            scale_token(self.scale.factor()),
            self.theme.token()
        )
    }

    #[must_use]
    pub fn golden_path(&self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(device_dir())
            .join(format!("{}.png", self.golden_name()))
    }
}

#[must_use]
pub fn device_dir() -> &'static str {
    #[cfg(windows)]
    {
        "warp"
    }
    #[cfg(target_os = "macos")]
    {
        "metal-real"
    }
    #[cfg(target_os = "linux")]
    {
        "lavapipe"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnapshotScene {
    Shapes,
    Shadow,
    Gradient,
    Colors,
    Image,
    Clip,
    ClipSubpixel,
    ColorEmoji,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceCoverage {
    Covered,
    NonGoal(&'static str),
}

impl SnapshotScene {
    pub const ALL: [Self; 9] = [
        Self::Shapes,
        Self::Shadow,
        Self::Gradient,
        Self::Colors,
        Self::Image,
        Self::Clip,
        Self::ClipSubpixel,
        Self::ColorEmoji,
        Self::Text,
    ];

    #[must_use]
    pub fn reference_coverage(self) -> ReferenceCoverage {
        match self {
            Self::Shapes | Self::Shadow | Self::Colors | Self::Clip | Self::ClipSubpixel => {
                ReferenceCoverage::Covered
            }
            Self::Gradient => ReferenceCoverage::NonGoal("gradient"),
            Self::Image => ReferenceCoverage::NonGoal("image"),
            Self::Text => ReferenceCoverage::NonGoal("text"),
            Self::ColorEmoji => ReferenceCoverage::NonGoal("color emoji"),
        }
    }

    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            Self::Shapes => "shapes",
            Self::Shadow => "shadow",
            Self::Gradient => "gradient",
            Self::Colors => "colors",
            Self::Image => "image",
            Self::Clip => "clip",
            Self::ClipSubpixel => "clip_subpixel",
            Self::ColorEmoji => "color_emoji",
            Self::Text => "text",
        }
    }

    #[must_use]
    pub fn size(self) -> LogicalSize {
        match self {
            Self::Shapes | Self::Shadow | Self::Gradient | Self::Clip | Self::ClipSubpixel => {
                LogicalSize::new(px(240.0), px(160.0))
            }
            Self::Colors | Self::Image => LogicalSize::new(px(160.0), px(120.0)),
            Self::ColorEmoji | Self::Text => LogicalSize::new(px(240.0), px(160.0)),
        }
    }

    fn build(self, app: &mut TestApp, theme: SnapshotTheme) {
        let palette = theme.palette();
        let root = root_of(app);
        match self {
            Self::Shapes => build_shapes(app, root, &palette),
            Self::Shadow => build_shadow(app, root, &palette),
            Self::Gradient => build_gradient(app, root, &palette),
            Self::Colors => build_colors(app, root, &palette),
            Self::Image => build_image(app, root, &palette),
            Self::Clip => build_clip(app, root, &palette),
            Self::ClipSubpixel => build_clip_subpixel(app, root, &palette),
            Self::ColorEmoji => build_color_emoji(app, root, &palette),
            Self::Text => build_text(app, root, &palette),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnapshotTheme {
    Light,
    Dark,
}

impl SnapshotTheme {
    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn palette(self) -> Palette {
        match self {
            Self::Light => Palette {
                backdrop: Color::from_rgba8([0xF4, 0xF4, 0xF6, 0xFF]),
                surface: Color::from_rgba8([0xFF, 0xFF, 0xFF, 0xFF]),
                ink: Color::from_rgba8([0x1B, 0x1F, 0x24, 0xFF]),
                accent: Color::from_rgba8([0x00, 0x91, 0xFF, 0xFF]),
                muted: Color::from_rgba8([0x8B, 0x8D, 0x98, 0xFF]),
            },
            Self::Dark => Palette {
                backdrop: Color::from_rgba8([0x10, 0x14, 0x18, 0xFF]),
                surface: Color::from_rgba8([0x1B, 0x20, 0x27, 0xFF]),
                ink: Color::from_rgba8([0xE6, 0xE8, 0xEB, 0xFF]),
                accent: Color::from_rgba8([0x4C, 0x9A, 0xFF, 0xFF]),
                muted: Color::from_rgba8([0x6E, 0x74, 0x80, 0xFF]),
            },
        }
    }
}

struct Palette {
    backdrop: Color,
    surface: Color,
    ink: Color,
    accent: Color,
    muted: Color,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SnapshotImage {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

impl fmt::Debug for SnapshotImage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in &self.rgba8 {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        formatter
            .debug_struct("SnapshotImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba8.len())
            .field("fnv1a", &hash)
            .finish()
    }
}

impl SnapshotImage {
    pub fn save_png(&self, path: &Path) -> Result<(), GoldenError> {
        let image = image::RgbaImage::from_raw(self.width, self.height, self.rgba8.clone())
            .ok_or_else(|| GoldenError::GoldenDecode {
                path: path.to_path_buf(),
                detail: SmolStr::new_static("buffer size does not match dimensions"),
            })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| GoldenError::Io {
                path: parent.to_path_buf(),
                detail: SmolStr::new(error.to_string()),
            })?;
        }
        image.save(path).map_err(|error| GoldenError::Io {
            path: path.to_path_buf(),
            detail: SmolStr::new(error.to_string()),
        })
    }

    pub fn load_png(path: &Path) -> Result<Self, GoldenError> {
        let bytes = std::fs::read(path).map_err(|error| GoldenError::Io {
            path: path.to_path_buf(),
            detail: SmolStr::new(error.to_string()),
        })?;
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .map_err(|error| GoldenError::GoldenDecode {
                path: path.to_path_buf(),
                detail: SmolStr::new(error.to_string()),
            })?;
        let rgba = decoded.to_rgba8();
        Ok(Self {
            width: rgba.width(),
            height: rgba.height(),
            rgba8: rgba.into_raw(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    NoRenderer,
    Gpu { detail: SmolStr },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tolerance {
    pub per_channel: u8,
    pub max_mismatch_ppm: u32,
}

impl Tolerance {
    pub const EXACT: Self = Self {
        per_channel: 0,
        max_mismatch_ppm: 0,
    };

    pub const GEOMETRY: Self = Self {
        per_channel: 2,
        max_mismatch_ppm: 0,
    };

    pub const ONE_LSB: Self = Self {
        per_channel: 1,
        max_mismatch_ppm: 0,
    };

    #[must_use]
    pub fn allowed_mismatches(&self, pixels: u32) -> u32 {
        let allowed = u64::from(pixels) * u64::from(self.max_mismatch_ppm) / 1_000_000;
        u32::try_from(allowed).unwrap_or(u32::MAX)
    }
}

impl Default for Tolerance {
    fn default() -> Self {
        Self {
            per_channel: 2,
            max_mismatch_ppm: 1_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotDiff {
    pub max_channel_diff: u8,
    pub avg_channel_diff: f32,
    pub mismatched_pixels: u32,
    pub compared_pixels: u32,
    pub first_mismatch: Option<(u32, u32)>,
    pub mismatch_bounds: Option<PixelBounds>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelBounds {
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

impl fmt::Display for PixelBounds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "({},{})-({},{})",
            self.min_x, self.min_y, self.max_x, self.max_y
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GoldenError {
    Snapshot(SnapshotError),
    Frame {
        detail: SmolStr,
    },
    Dimensions {
        actual: (u32, u32),
        golden: (u32, u32),
    },
    Io {
        path: PathBuf,
        detail: SmolStr,
    },
    GoldenDecode {
        path: PathBuf,
        detail: SmolStr,
    },
    Malformed {
        detail: SmolStr,
    },
    Diff {
        case: SmolStr,
        diff: SnapshotDiff,
        allowed: u32,
        golden: PathBuf,
        heatmap: PathBuf,
    },
}

impl fmt::Display for GoldenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(error) => write!(f, "snapshot failed: {error:?}"),
            Self::Frame { detail } => write!(f, "frame failed: {detail}"),
            Self::Dimensions { actual, golden } => write!(
                f,
                "snapshot is {}x{} but the golden is {}x{}",
                actual.0, actual.1, golden.0, golden.1
            ),
            Self::Io { path, detail } => {
                write!(f, "golden io failed at {}: {detail}", path.display())
            }
            Self::GoldenDecode { path, detail } => {
                write!(
                    f,
                    "golden at {} is not a valid png: {detail}",
                    path.display()
                )
            }
            Self::Malformed { detail } => write!(f, "snapshot image is malformed: {detail}"),
            Self::Diff {
                case,
                diff,
                allowed,
                golden,
                heatmap,
            } => {
                let percent = 100.0 * f64::from(diff.mismatched_pixels)
                    / f64::from(diff.compared_pixels.max(1));
                let first = diff.first_mismatch.map_or_else(
                    || SmolStr::new_static("-"),
                    |(x, y)| format_smolstr!("{x},{y}"),
                );
                let bounds = diff.mismatch_bounds.map_or_else(
                    || SmolStr::new_static("-"),
                    |bounds| format_smolstr!("{bounds}"),
                );
                write!(
                    f,
                    "golden `{case}` differs: {} mismatched of {} pixels ({percent:.3}%, allowed {allowed}), \
                     max channel diff {}, first mismatch ({first}), mismatch bounds {bounds}, \
                     golden {}, heatmap {}",
                    diff.mismatched_pixels,
                    diff.compared_pixels,
                    diff.max_channel_diff,
                    golden.display(),
                    heatmap.display()
                )
            }
        }
    }
}

pub fn compare(
    actual: &SnapshotImage,
    golden: &SnapshotImage,
    tolerance: Tolerance,
) -> Result<SnapshotDiff, GoldenError> {
    if (actual.width, actual.height) != (golden.width, golden.height) {
        return Err(GoldenError::Dimensions {
            actual: (actual.width, actual.height),
            golden: (golden.width, golden.height),
        });
    }
    let pixels = actual.width as usize * actual.height as usize;
    let expected = pixels * 4;
    if actual.rgba8.len() != expected || golden.rgba8.len() != expected {
        return Err(GoldenError::Malformed {
            detail: format_smolstr!(
                "{}x{} needs {expected} bytes but got {} (actual) / {} (golden)",
                actual.width,
                actual.height,
                actual.rgba8.len(),
                golden.rgba8.len()
            ),
        });
    }

    let mut max_channel_diff = 0u8;
    let mut sum = 0u64;
    let mut mismatched_pixels = 0u32;
    let mut first_mismatch = None;
    let mut mismatch_bounds: Option<PixelBounds> = None;
    for (index, (actual_pixel, golden_pixel)) in actual
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.rgba8.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let mut pixel_max = 0u8;
        for channel in 0..4 {
            let diff = actual_pixel[channel].abs_diff(golden_pixel[channel]);
            pixel_max = pixel_max.max(diff);
            sum += u64::from(diff);
        }
        max_channel_diff = max_channel_diff.max(pixel_max);
        if pixel_max > tolerance.per_channel {
            mismatched_pixels += 1;
            let x = (index % actual.width as usize) as u32;
            let y = (index / actual.width as usize) as u32;
            if first_mismatch.is_none() {
                first_mismatch = Some((x, y));
            }
            mismatch_bounds = Some(match mismatch_bounds {
                None => PixelBounds {
                    min_x: x,
                    min_y: y,
                    max_x: x,
                    max_y: y,
                },
                Some(bounds) => PixelBounds {
                    min_x: bounds.min_x.min(x),
                    min_y: bounds.min_y.min(y),
                    max_x: bounds.max_x.max(x),
                    max_y: bounds.max_y.max(y),
                },
            });
        }
    }
    let channels = (pixels * 4).max(1) as f32;
    Ok(SnapshotDiff {
        max_channel_diff,
        avg_channel_diff: sum as f32 / channels,
        mismatched_pixels,
        compared_pixels: pixels as u32,
        first_mismatch,
        mismatch_bounds,
    })
}

pub fn mount(app: &mut TestApp, scene: SnapshotScene, theme: SnapshotTheme) {
    scene.build(app, theme);
}

pub fn capture(case: SnapshotCase) -> Result<SnapshotImage, GoldenError> {
    let mut app = TestApp::with_options(WindowOptions {
        title: SmolStr::new_static("kytrix golden"),
        size: case.size,
        ..WindowOptions::default()
    });
    app.set_dpr(case.scale);
    mount(&mut app, case.scene, case.theme);
    app.drain().map_err(|error| GoldenError::Frame {
        detail: SmolStr::new(error.to_string()),
    })?;
    app.snapshot(case).map_err(GoldenError::Snapshot)
}

pub fn write_golden(case: SnapshotCase, image: &SnapshotImage) -> Result<(), GoldenError> {
    image.save_png(&case.golden_path())
}

pub fn assert_golden(
    case: SnapshotCase,
    tolerance: Tolerance,
) -> Result<SnapshotDiff, GoldenError> {
    let actual = capture(case)?;
    if bless_requested() {
        write_golden(case, &actual)?;
        eprintln!(
            "blessed by UI_CORE_BLESS: {} -> {}",
            case.golden_name(),
            case.golden_path().display()
        );
    }
    let path = case.golden_path();
    let golden = SnapshotImage::load_png(&path)?;
    let diff = compare(&actual, &golden, tolerance)?;
    let allowed = tolerance.allowed_mismatches(diff.compared_pixels);
    if diff.mismatched_pixels > allowed {
        let heatmap = write_heatmap(&case.golden_name(), &actual, &golden, tolerance)?;
        return Err(GoldenError::Diff {
            case: case.golden_name(),
            diff,
            allowed,
            golden: path,
            heatmap,
        });
    }
    Ok(diff)
}

pub fn gpu_guard() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[must_use]
pub fn gpu_pixel_exempt() -> bool {
    gpu_pixel_exempt_value(std::env::var("KYTRIX_TEST_SKIP_GPU_PIXELS").ok().as_deref())
}

#[must_use]
pub fn gpu_pixel_exempt_value(value: Option<&str>) -> bool {
    value == Some("1")
}

fn bless_requested() -> bool {
    std::env::var_os("UI_CORE_BLESS").is_some()
}

fn scale_token(scale: f32) -> SmolStr {
    let text = format_smolstr!("{scale:.2}");
    SmolStr::new(text.trim_end_matches('0').trim_end_matches('.'))
}

fn write_heatmap(
    name: &SmolStr,
    actual: &SnapshotImage,
    golden: &SnapshotImage,
    tolerance: Tolerance,
) -> Result<PathBuf, GoldenError> {
    let mut rgba = actual.rgba8.clone();
    for (pixel, reference) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(golden.rgba8.as_chunks::<4>().0.iter())
    {
        let over = pixel
            .iter()
            .zip(reference.iter())
            .any(|(actual, golden)| actual.abs_diff(*golden) > tolerance.per_channel);
        if over {
            pixel.copy_from_slice(&[255, 0, 255, 255]);
        } else {
            for channel in pixel.iter_mut().take(3) {
                *channel /= 2;
            }
            pixel[3] = 255;
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/golden-diff")
        .join(format!("{name}.png"));
    SnapshotImage {
        width: actual.width,
        height: actual.height,
        rgba8: rgba,
    }
    .save_png(&path)?;
    Ok(path)
}

fn root_of(app: &TestApp) -> NodeId {
    let window = app.window_id();
    app.app()
        .window(window)
        .expect("TestApp's window must exist")
        .tree()
        .root()
}

fn box_node(app: &mut TestApp, parent: NodeId, id: &str, rect: LogicalRect, paint: PaintSpec) {
    let window = app.window_id();
    let _ = NodeBuilder::boxed()
        .layout_override(rect)
        .paint(paint)
        .id(id)
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            parent,
        )
        .expect("scene node");
}

fn style_node(
    app: &mut TestApp,
    parent: NodeId,
    id: &str,
    style: Style,
    paint: PaintSpec,
) -> NodeId {
    let window = app.window_id();
    NodeBuilder::boxed()
        .style(style)
        .paint(paint)
        .id(id)
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            parent,
        )
        .expect("scene container")
}

fn abs_style(rect: LogicalRect, clip: Clip) -> Style {
    let mut style = StyleBuilder::new()
        .absolute()
        .left(rect.origin.x)
        .top(rect.origin.y)
        .size(rect.size.width, rect.size.height)
        .build();
    style.clip = clip;
    style
}

fn build_backdrop(app: &mut TestApp, root: NodeId, palette: &Palette) {
    box_node(
        app,
        root,
        "scene.backdrop",
        LogicalRect::new(px(0.0), px(0.0), px(240.0), px(160.0)),
        PaintSpec {
            background: palette.backdrop,
            ..PaintSpec::default()
        },
    );
}

fn build_shapes(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    box_node(
        app,
        root,
        "shapes.rect",
        LogicalRect::new(px(8.0), px(8.0), px(100.0), px(60.0)),
        PaintSpec {
            background: palette.accent,
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "shapes.radii",
        LogicalRect::new(px(120.0), px(8.0), px(100.0), px(60.0)),
        PaintSpec {
            background: palette.surface,
            corner_radius: [px(0.0), px(4.0), px(12.0), px(24.0)],
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "shapes.hairline",
        LogicalRect::new(px(8.0), px(78.0), px(100.0), px(60.0)),
        PaintSpec {
            background: palette.surface,
            border: Some(Border {
                width: px(1.0),
                color: palette.accent,
            }),
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "shapes.rounded_border",
        LogicalRect::new(px(120.0), px(78.0), px(100.0), px(60.0)),
        PaintSpec {
            background: palette.surface,
            corner_radius: [px(12.0); 4],
            border: Some(Border {
                width: px(2.0),
                color: palette.ink,
            }),
            ..PaintSpec::default()
        },
    );
}

fn build_color_emoji(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    let window = app.window_id();
    for (index, (id, text)) in [
        ("emoji.globe", "\u{1F30D}"),
        (
            "emoji.family",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        ),
        ("emoji.flag", "\u{1F1E8}\u{1F1F3}"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut style = TextStylePatch::new(px(48.0));
        style.color = Some(palette.ink);
        let rect = LogicalRect::new(px(8.0), px(4.0 + index as f32 * 50.0), px(224.0), px(48.0));
        let _ = NodeBuilder::text(text, style)
            .layout_override(rect)
            .id(id)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("emoji text node");
    }
}

fn build_text(app: &mut TestApp, root: NodeId, palette: &Palette) {
    box_node(
        app,
        root,
        "text.backdrop",
        LogicalRect::new(px(0.0), px(0.0), px(240.0), px(160.0)),
        PaintSpec {
            background: palette.surface,
            ..PaintSpec::default()
        },
    );
    let window = app.window_id();
    let rows = [
        (
            "text.plain",
            "Kytrix 0123",
            TextStylePatch::new(px(14.0)),
            224.0,
        ),
        (
            "text.cjk",
            "你好世界 引擎",
            TextStylePatch::new(px(14.0)),
            224.0,
        ),
        (
            "text.ellipsis",
            "A long single line truncated with an ellipsis",
            TextStylePatch::new(px(14.0)).with_overflow(TextOverflow::Ellipsis, 1),
            140.0,
        ),
        (
            "text.color",
            "Accent colored text",
            TextStylePatch::new(px(14.0)).with_color(palette.accent),
            224.0,
        ),
        (
            "text.decorated",
            "Underline and strikethrough",
            TextStylePatch::new(px(14.0))
                .with_underline(px(1.0), Some(palette.accent))
                .with_strikethrough(px(1.0), Some(palette.accent)),
            224.0,
        ),
    ];
    for (index, (id, content, mut style, width)) in rows.into_iter().enumerate() {
        if index != 3 {
            style.color = Some(palette.ink);
        }
        let rect = LogicalRect::new(px(8.0), px(10.0 + index as f32 * 28.0), px(width), px(24.0));
        let _ = NodeBuilder::text(content, style)
            .layout_override(rect)
            .id(id)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("text scene node");
    }
}

fn build_shadow(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    box_node(
        app,
        root,
        "shadow.tight",
        LogicalRect::new(px(40.0), px(30.0), px(120.0), px(50.0)),
        PaintSpec {
            background: palette.surface,
            shadows: Shadows::from(ShadowSpec {
                offset: crate::math::LogicalPoint::new(px(2.0), px(4.0)),
                blur: px(4.0),
                spread: px(0.0),
                color: palette.ink,
            }),
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "shadow.wide",
        LogicalRect::new(px(70.0), px(95.0), px(120.0), px(40.0)),
        PaintSpec {
            background: palette.surface,
            corner_radius: [px(8.0); 4],
            shadows: Shadows::from(ShadowSpec {
                offset: crate::math::LogicalPoint::new(px(0.0), px(6.0)),
                blur: px(16.0),
                spread: px(0.0),
                color: palette.muted,
            }),
            ..PaintSpec::default()
        },
    );
}

fn build_gradient(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    let stops = [
        (
            GradientKind::Horizontal,
            LogicalRect::new(px(8.0), px(8.0), px(224.0), px(42.0)),
        ),
        (
            GradientKind::Vertical,
            LogicalRect::new(px(8.0), px(58.0), px(224.0), px(42.0)),
        ),
        (
            GradientKind::Radial,
            LogicalRect::new(px(8.0), px(108.0), px(224.0), px(44.0)),
        ),
    ];
    for (index, (kind, rect)) in stops.into_iter().enumerate() {
        box_node(
            app,
            root,
            match index {
                0 => "gradient.horizontal",
                1 => "gradient.vertical",
                _ => "gradient.radial",
            },
            rect,
            PaintSpec {
                background: Color::TRANSPARENT,
                gradient: Some(Gradient {
                    from: Color::Oklch {
                        l: 0.72,
                        c: 0.28,
                        h: 25.0,
                        alpha: 1.0,
                    },
                    to: Color::Oklab {
                        l: 0.45,
                        a: -0.12,
                        b: -0.18,
                        alpha: 1.0,
                    },
                    kind,
                }),
                ..PaintSpec::default()
            },
        );
    }
    box_node(
        app,
        root,
        "gradient.flat",
        LogicalRect::new(px(8.0), px(8.0), px(8.0), px(8.0)),
        PaintSpec {
            background: palette.accent,
            ..PaintSpec::default()
        },
    );
}

fn build_colors(app: &mut TestApp, root: NodeId, palette: &Palette) {
    box_node(
        app,
        root,
        "colors.backdrop",
        LogicalRect::new(px(0.0), px(0.0), px(160.0), px(120.0)),
        PaintSpec {
            background: palette.backdrop,
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "colors.stack.red",
        LogicalRect::new(px(12.0), px(12.0), px(60.0), px(60.0)),
        PaintSpec {
            background: Color::Srgb {
                r: 0.95,
                g: 0.2,
                b: 0.25,
                alpha: 0.55,
            },
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "colors.stack.blue",
        LogicalRect::new(px(42.0), px(32.0), px(60.0), px(60.0)),
        PaintSpec {
            background: Color::Srgb {
                r: 0.1,
                g: 0.35,
                b: 0.95,
                alpha: 0.45,
            },
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "colors.stack.white",
        LogicalRect::new(px(72.0), px(52.0), px(60.0), px(60.0)),
        PaintSpec {
            background: Color::Srgb {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                alpha: 0.3,
            },
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "colors.oklch",
        LogicalRect::new(px(12.0), px(84.0), px(60.0), px(24.0)),
        PaintSpec {
            background: Color::Oklch {
                l: 0.6,
                c: 0.36,
                h: 145.0,
                alpha: 1.0,
            },
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        root,
        "colors.oklch_edge",
        LogicalRect::new(px(88.0), px(84.0), px(60.0), px(24.0)),
        PaintSpec {
            background: Color::Oklch {
                l: 0.9,
                c: 0.29,
                h: 300.0,
                alpha: 1.0,
            },
            ..PaintSpec::default()
        },
    );
}

fn build_image(app: &mut TestApp, root: NodeId, palette: &Palette) {
    box_node(
        app,
        root,
        "image.backdrop",
        LogicalRect::new(px(0.0), px(0.0), px(160.0), px(120.0)),
        PaintSpec {
            background: palette.backdrop,
            ..PaintSpec::default()
        },
    );
    let window = app.window_id();
    let icon = app
        .app_mut()
        .insert_bitmap_for_window(window, &snapshot_png())
        .expect("the synthetic 16x16 png must decode");
    let slots = [
        LogicalRect::new(px(16.0), px(16.0), px(16.0), px(16.0)),
        LogicalRect::new(px(48.0), px(16.0), px(32.0), px(32.0)),
        LogicalRect::new(px(16.0), px(56.0), px(16.0), px(16.0)),
    ];
    let modulations = [
        Color::WHITE,
        Color::WHITE,
        Color::Srgb {
            r: 1.0,
            g: 0.35,
            b: 0.2,
            alpha: 0.6,
        },
    ];
    for (index, (bounds, modulation)) in slots.into_iter().zip(modulations).enumerate() {
        let tile = app
            .app_mut()
            .prepare_image_variant(window, icon, bounds.size, ImageFit::Fill)
            .expect("the native bitmap variant is always available");
        let local = LogicalRect::from_origin_size(LogicalPoint::ZERO, bounds.size);
        let mut canvas = Canvas::new(local);
        canvas.push_image(Image {
            bounds: local,
            tile,
            modulation,
        });
        let _ = NodeBuilder::canvas(canvas)
            .layout_override(bounds)
            .id(match index {
                0 => "image.one_to_one",
                1 => "image.double",
                _ => "image.modulated",
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("image node");
    }
}

fn build_clip(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    let outer = style_node(
        app,
        root,
        "clip.outer",
        abs_style(
            LogicalRect::new(px(8.0), px(8.0), px(140.0), px(90.0)),
            Clip::Bounds,
        ),
        PaintSpec {
            background: palette.surface,
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        outer,
        "clip.outer.overflow",
        LogicalRect::new(px(100.0), px(50.0), px(100.0), px(80.0)),
        PaintSpec {
            background: palette.accent,
            ..PaintSpec::default()
        },
    );
    let inner = style_node(
        app,
        outer,
        "clip.inner",
        abs_style(
            LogicalRect::new(px(16.0), px(16.0), px(80.0), px(50.0)),
            Clip::Bounds,
        ),
        PaintSpec {
            background: palette.muted,
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        inner,
        "clip.inner.overflow",
        LogicalRect::new(px(24.0), px(24.0), px(120.0), px(70.0)),
        PaintSpec {
            background: palette.ink,
            ..PaintSpec::default()
        },
    );
    box_node(
        app,
        outer,
        "clip.outer.free",
        LogicalRect::new(px(130.0), px(10.0), px(40.0), px(20.0)),
        PaintSpec {
            background: palette.ink,
            ..PaintSpec::default()
        },
    );
}

fn build_clip_subpixel(app: &mut TestApp, root: NodeId, palette: &Palette) {
    build_backdrop(app, root, palette);
    let outer = style_node(
        app,
        root,
        "clip.subpixel.outer",
        abs_style(
            LogicalRect::new(px(24.25), px(20.5), px(132.25), px(76.25)),
            Clip::Bounds,
        ),
        PaintSpec::default(),
    );
    box_node(
        app,
        outer,
        "clip.subpixel.overflow",
        LogicalRect::new(px(-40.0), px(-30.0), px(400.0), px(300.0)),
        PaintSpec {
            background: palette.ink,
            ..PaintSpec::default()
        },
    );
}

fn snapshot_png() -> Vec<u8> {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let rgba = match (x < 8, y < 8) {
                (true, true) => [230u8, 80, 60, 255],
                (false, true) => [240, 190, 70, 170],
                (true, false) => [70, 160, 230, 85],
                (false, false) => [40, 40, 40, 0],
            };
            pixels.extend_from_slice(&rgba);
        }
    }
    let image = image::RgbaImage::from_raw(16, 16, pixels).expect("16x16 buffer");
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use smol_str::SmolStr;

    use super::{
        GoldenError, SnapshotCase, SnapshotDiff, SnapshotError, SnapshotImage, SnapshotScene,
        SnapshotTheme, Tolerance, compare, scale_token,
    };
    use crate::{
        interaction::ScrollConfig,
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, dp, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            canvas::Canvas,
            color::Color,
            instance::{FrameOp, GpuGlyphRun},
            style::{Clip, PaintSpec},
        },
        test_support::app::TestApp,
        text::{TextContent, TextStylePatch},
        window::WindowOptions,
    };

    fn image(width: u32, height: u32, fill: [u8; 4]) -> SnapshotImage {
        SnapshotImage {
            width,
            height,
            rgba8: fill.repeat((width * height) as usize),
        }
    }

    fn solid_case(scene: SnapshotScene, theme: SnapshotTheme, scale: f32) -> SnapshotCase {
        SnapshotCase {
            scene,
            theme,
            size: LogicalSize::new(px(10.0), px(10.0)),
            scale: DevicePixelRatio::new(scale).expect("scale"),
        }
    }

    #[test]
    fn snapshot_image_debug_is_a_summary() {
        let image = image(8, 8, [0xAB, 0xCD, 0xEF, 0xFF]);
        let debug = format!("{image:?}");
        assert!(debug.contains("SnapshotImage"), "{debug}");
        assert!(debug.contains("fnv1a"), "{debug}");
        assert!(debug.contains("bytes"), "{debug}");
        assert!(
            debug.len() < 200,
            "Debug 必须是摘要，不得打印整幅像素缓冲：{} bytes",
            debug.len()
        );
        assert!(!debug.contains("rgba8: ["), "{debug}");
    }

    #[test]
    fn golden_name_uses_trimmed_scale() {
        assert_eq!(scale_token(1.0), "1");
        assert_eq!(scale_token(1.25), "1.25");
        assert_eq!(scale_token(2.0), "2");
        assert_eq!(scale_token(1.5), "1.5");
        assert_eq!(
            solid_case(SnapshotScene::Shapes, SnapshotTheme::Dark, 1.25).golden_name(),
            "shapes_1.25_dark"
        );
    }

    #[test]
    fn golden_path_is_under_the_device_directory() {
        let path = solid_case(SnapshotScene::Clip, SnapshotTheme::Light, 2.0).golden_path();
        let expected = format!("tests/golden/{}/clip_2_light.png", super::device_dir());
        assert!(path.ends_with(Path::new(&expected)), "{path:?}");
    }

    #[test]
    fn golden_path_is_unique_per_case() {
        let mut names = Vec::new();
        for scene in SnapshotScene::ALL {
            for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
                for scale in [1.0f32, 1.25, 2.0] {
                    names.push(solid_case(scene, theme, scale).golden_name().to_string());
                }
            }
        }
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count, "golden 文件名必须唯一");
    }

    #[test]
    fn compare_identical_images_is_zero() {
        let actual = image(3, 2, [10, 20, 30, 40]);
        let diff = compare(&actual, &actual, Tolerance::default()).expect("compare");
        assert_eq!(
            diff,
            SnapshotDiff {
                max_channel_diff: 0,
                avg_channel_diff: 0.0,
                mismatched_pixels: 0,
                compared_pixels: 6,
                first_mismatch: None,
                mismatch_bounds: None,
            }
        );
    }

    #[test]
    fn compare_counts_mismatched_pixels() {
        let actual = image(2, 2, [100, 100, 100, 255]);
        let mut golden = actual.clone();
        golden.rgba8[0] = 103;
        golden.rgba8[5] = 102;

        let diff = compare(&actual, &golden, Tolerance::default()).expect("compare");
        assert_eq!(diff.mismatched_pixels, 1);
        assert_eq!(diff.max_channel_diff, 3);
        assert_eq!(diff.first_mismatch, Some((0, 0)));

        let exact = compare(&actual, &golden, Tolerance::EXACT).expect("compare");
        assert_eq!(exact.mismatched_pixels, 2, "EXACT 容差下两处都不匹配");
    }

    #[test]
    fn compare_reports_the_mismatch_bounds() {
        let actual = image(3, 2, [0, 0, 0, 255]);
        let mut golden = actual.clone();
        golden.rgba8[0] = 9;
        golden.rgba8[8] = 9;
        golden.rgba8[17] = 9;

        let diff = compare(&actual, &golden, Tolerance::default()).expect("compare");
        assert_eq!(diff.mismatched_pixels, 3);
        assert_eq!(diff.first_mismatch, Some((0, 0)));
        assert_eq!(
            diff.mismatch_bounds,
            Some(super::PixelBounds {
                min_x: 0,
                min_y: 0,
                max_x: 2,
                max_y: 1,
            })
        );
        assert_eq!(
            diff.mismatch_bounds.map(|bounds| bounds.to_string()),
            Some("(0,0)-(2,1)".to_string())
        );
    }

    #[test]
    fn compare_reports_max_and_avg() {
        let actual = image(1, 1, [0, 0, 0, 0]);
        let golden = SnapshotImage {
            width: 1,
            height: 1,
            rgba8: vec![4, 8, 12, 16],
        };
        let diff = compare(&actual, &golden, Tolerance::default()).expect("compare");
        assert_eq!(diff.max_channel_diff, 16);
        assert!((diff.avg_channel_diff - 10.0).abs() < f32::EPSILON);
    }

    #[test]
    fn compare_records_first_divergent_pixel() {
        let actual = image(3, 1, [0, 0, 0, 255]);
        let mut golden = actual.clone();
        golden.rgba8[8] = 200;

        let diff = compare(&actual, &golden, Tolerance::default()).expect("compare");
        assert_eq!(diff.first_mismatch, Some((2, 0)));
    }

    #[test]
    fn compare_rejects_dimension_mismatch() {
        let actual = image(2, 2, [0; 4]);
        let golden = image(2, 3, [0; 4]);
        assert_eq!(
            compare(&actual, &golden, Tolerance::default()),
            Err(GoldenError::Dimensions {
                actual: (2, 2),
                golden: (2, 3)
            })
        );
    }

    #[test]
    fn compare_rejects_a_malformed_buffer_in_every_profile() {
        let mut actual = image(2, 2, [0; 4]);
        actual.rgba8.truncate(12);
        assert!(matches!(
            compare(&actual, &image(2, 2, [0; 4]), Tolerance::default()),
            Err(GoldenError::Malformed { .. })
        ));

        let mut golden = image(2, 2, [0; 4]);
        golden.rgba8.push(0);
        assert!(matches!(
            compare(&image(2, 2, [0; 4]), &golden, Tolerance::default()),
            Err(GoldenError::Malformed { .. })
        ));
    }

    #[test]
    fn diff_error_reports_count_max_first_and_bounds() {
        let error = GoldenError::Diff {
            case: SmolStr::new_static("shapes_1_light"),
            diff: SnapshotDiff {
                max_channel_diff: 9,
                avg_channel_diff: 0.5,
                mismatched_pixels: 3,
                compared_pixels: 4,
                first_mismatch: Some((1, 0)),
                mismatch_bounds: Some(super::PixelBounds {
                    min_x: 1,
                    min_y: 0,
                    max_x: 1,
                    max_y: 1,
                }),
            },
            allowed: 0,
            golden: PathBuf::from("golden.png"),
            heatmap: PathBuf::from("heatmap.png"),
        };
        let text = error.to_string();
        assert!(text.contains("3 mismatched of 4 pixels"), "{text}");
        assert!(text.contains("allowed 0"), "{text}");
        assert!(text.contains("max channel diff 9"), "{text}");
        assert!(text.contains("first mismatch (1,0)"), "{text}");
        assert!(text.contains("mismatch bounds (1,0)-(1,1)"), "{text}");
        assert!(text.contains("golden.png"), "{text}");
        assert!(text.contains("heatmap.png"), "{text}");
    }

    fn pixel(image: &SnapshotImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y as usize) * (image.width as usize) + (x as usize)) * 4;
        image.rgba8[offset..offset + 4]
            .try_into()
            .expect("4 bytes per pixel")
    }

    fn channel_span(a: [u8; 4], b: [u8; 4]) -> u8 {
        a.iter()
            .zip(b.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn the_text_scene_renders_every_monochrome_text_path_and_matches_the_golden() {
        let _guard = super::gpu_guard();
        let case = SnapshotCase {
            scene: SnapshotScene::Text,
            theme: SnapshotTheme::Light,
            size: SnapshotScene::Text.size(),
            scale: DevicePixelRatio::ONE,
        };
        let has_golden = case.golden_path().exists() || std::env::var_os("UI_CORE_BLESS").is_some();
        let image = match super::capture(case) {
            Ok(image) => image,
            Err(error) if !has_golden => {
                eprintln!(
                    "skip text pixel case {}: {error} (no golden for this device)",
                    case.golden_name()
                );
                return;
            }
            Err(error) => panic!("text golden capture failed: {error}"),
        };
        let surface = pixel(&image, 1, 1);
        let band = |index: usize| -> (usize, usize) {
            let top = 10 + index * 28;
            (top, top + 24)
        };
        let ink_in_band = |index: usize| {
            let (top, bottom) = band(index);
            let mut count = 0usize;
            for y in top..bottom {
                for x in 8..236 {
                    if channel_span(pixel(&image, x as u32, y as u32), surface) > 32 {
                        count += 1;
                    }
                }
            }
            count
        };
        for (index, name) in ["plain", "cjk", "ellipsis", "color", "decorated"]
            .into_iter()
            .enumerate()
        {
            let ink = ink_in_band(index);
            assert!(
                ink > 20,
                "文本行 {name} 必须画出单色字形（band {index} 实测 {ink} 个非底色像素）"
            );
        }
        let (top, bottom) = band(3);
        let mut accent_pixels = 0usize;
        for y in top..bottom {
            for x in 8..236 {
                let [r, g, b, a] = pixel(&image, x as u32, y as u32);
                if a > 0 && b > 120 && b > r.saturating_add(40) && g < 220 {
                    accent_pixels += 1;
                }
            }
        }
        assert!(
            accent_pixels > 20,
            "颜色行必须用 accent 色绘制（实测 {accent_pixels} 个蓝色像素）"
        );
        if !has_golden {
            eprintln!(
                "skip text golden {}: no golden for this device (pixel checks above still ran)",
                case.golden_name()
            );
            return;
        }
        let diff = super::assert_golden(case, Tolerance::default())
            .unwrap_or_else(|error| panic!("golden {}: {error}", case.golden_name()));
        eprintln!(
            "{} max={} avg={:.3} mismatch={}/{}",
            case.golden_name(),
            diff.max_channel_diff,
            diff.avg_channel_diff,
            diff.mismatched_pixels,
            diff.compared_pixels
        );
    }

    #[test]
    fn tolerance_default_is_the_recorded_value() {
        let tolerance = Tolerance::default();
        assert_eq!(tolerance.per_channel, 2);
        assert_eq!(tolerance.max_mismatch_ppm, 1_000, "0.1%");
        assert_eq!(Tolerance::GEOMETRY.per_channel, 2);
        assert_eq!(Tolerance::GEOMETRY.max_mismatch_ppm, 0);
        assert_eq!(Tolerance::GEOMETRY.allowed_mismatches(38_400), 0);
    }

    #[test]
    fn tolerance_allows_a_ratio_of_mismatched_pixels() {
        let tolerance = Tolerance::default();
        assert_eq!(tolerance.allowed_mismatches(38_400), 38);
        assert_eq!(tolerance.allowed_mismatches(1_000), 1);
        assert_eq!(tolerance.allowed_mismatches(4), 0);
        assert_eq!(Tolerance::EXACT.allowed_mismatches(38_400), 0);
    }

    #[test]
    fn snapshot_case_is_copy_and_debug() {
        fn assert_copy<T: Copy + std::fmt::Debug>() {}
        assert_copy::<SnapshotCase>();
        assert_copy::<SnapshotScene>();
        assert_copy::<SnapshotTheme>();
        let case = SnapshotCase::default();
        assert_eq!(case.scene, SnapshotScene::Shapes);
        assert_eq!(case.theme, SnapshotTheme::Light);
    }

    #[test]
    fn snapshot_png_is_a_valid_png() {
        let bytes = super::snapshot_png();
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
        let decoded = image::load_from_memory(&bytes).expect("png");
        assert_eq!((decoded.width(), decoded.height()), (16, 16));
    }

    #[test]
    fn device_dir_matches_the_platform_backend() {
        let expected = if cfg!(windows) {
            "warp"
        } else if cfg!(target_os = "macos") {
            "metal-real"
        } else {
            "lavapipe"
        };
        assert_eq!(super::device_dir(), expected);
        let case = SnapshotCase::default();
        assert!(
            case.golden_path().starts_with(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/golden")
                    .join(expected)
            ),
            "{:?}",
            case.golden_path()
        );
    }

    static LEGACY_GUARD_ENGAGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    struct LegacyGlyphInstances;

    impl LegacyGlyphInstances {
        fn engage() -> Self {
            debug_assert!(
                !LEGACY_GUARD_ENGAGED.swap(true, std::sync::atomic::Ordering::Relaxed),
                "legacy glyph A/B guard must never nest (the flag is process-global)"
            );
            crate::paint::instance::set_legacy_glyph_instances(true);
            Self
        }
    }

    impl Drop for LegacyGlyphInstances {
        fn drop(&mut self) {
            crate::paint::instance::set_legacy_glyph_instances(false);
            LEGACY_GUARD_ENGAGED.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn ab_gpu_failure(error: &GoldenError) -> bool {
        matches!(
            error,
            GoldenError::Snapshot(SnapshotError::NoRenderer | SnapshotError::Gpu { .. })
        )
    }

    fn skip_unsupported_gpu(label: &str, case: SnapshotCase, error: &GoldenError) {
        assert!(
            super::gpu_pixel_exempt(),
            "{label} {} 的 GPU 像素比较不可执行：{error}；\
             如需在无呈现后端的环境显式豁免，设置 KYTRIX_TEST_SKIP_GPU_PIXELS=1",
            case.golden_name()
        );
        eprintln!(
            "skip {label} {}: {error} (explicitly exempted by KYTRIX_TEST_SKIP_GPU_PIXELS=1)",
            case.golden_name()
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum AbClipScene {
        Rect,
        Rounded,
        Scroll,
    }

    impl AbClipScene {
        fn name(self) -> &'static str {
            match self {
                Self::Rect => "rect clip",
                Self::Rounded => "rounded clip",
                Self::Scroll => "scroll",
            }
        }
    }

    fn ab_app(case: SnapshotCase) -> TestApp {
        let mut app = TestApp::with_options(WindowOptions {
            title: SmolStr::new_static("kytrix glyph-run A/B"),
            size: case.size,
            ..WindowOptions::default()
        });
        app.set_dpr(case.scale);
        app
    }

    fn ab_text_style() -> TextStylePatch {
        TextStylePatch::new(px(16.0)).with_color(Color::BLACK)
    }

    fn ab_backdrop(app: &mut TestApp, root: NodeId) {
        super::box_node(
            app,
            root,
            "ab.backdrop",
            LogicalRect::new(px(0.0), px(0.0), px(240.0), px(160.0)),
            PaintSpec {
                background: Color::from_rgba8([0xFF, 0xFF, 0xFF, 0xFF]),
                ..PaintSpec::default()
            },
        );
    }

    fn ab_panel(app: &mut TestApp, root: NodeId, id: &str, rect: LogicalRect) -> NodeId {
        super::style_node(
            app,
            root,
            id,
            super::abs_style(rect, Clip::Bounds),
            PaintSpec {
                background: Color::from_rgba8([0xE8, 0xEC, 0xF2, 0xFF]),
                ..PaintSpec::default()
            },
        )
    }

    fn ab_build_text_in_rect_clip(app: &mut TestApp) {
        let root = super::root_of(app);
        ab_backdrop(app, root);
        let window = app.window_id();
        let outer = ab_panel(
            app,
            root,
            "ab.rect_clip.outer",
            LogicalRect::new(px(8.0), px(8.0), px(120.0), px(80.0)),
        );
        NodeBuilder::text("clipped glyph run 0123", ab_text_style())
            .layout_override(LogicalRect::new(px(-24.0), px(24.0), px(220.0), px(24.0)))
            .id("ab.rect_clip.text")
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                outer,
            )
            .expect("rect clipped text");
    }

    fn ab_build_text_in_rounded_clip(app: &mut TestApp) {
        let root = super::root_of(app);
        ab_backdrop(app, root);
        let window = app.window_id();
        let outer = ab_panel(
            app,
            root,
            "ab.rounded_clip.outer",
            LogicalRect::new(px(8.0), px(8.0), px(160.0), px(100.0)),
        );
        let local = LogicalRect::new(px(0.0), px(0.0), px(120.0), px(64.0));
        let container = super::style_node(
            app,
            outer,
            "ab.rounded_clip.container",
            super::abs_style(
                LogicalRect::new(px(16.0), px(16.0), px(120.0), px(64.0)),
                Clip::Rounded([px(18.0); 4]),
            ),
            PaintSpec::default(),
        );
        let mut canvas = Canvas::new(local);
        assert!(
            canvas.push_text(
                TextContent::new("rounded clip glyph run 45", ab_text_style()),
                LogicalPoint::new(px(-10.0), px(18.0)),
            ),
            "canvas 文本不得为空"
        );
        NodeBuilder::canvas(canvas)
            .layout_override(local)
            .id("ab.rounded_clip.canvas")
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                container,
            )
            .expect("rounded clip canvas");
    }

    fn ab_build_text_in_scroll(app: &mut TestApp) {
        let root = super::root_of(app);
        ab_backdrop(app, root);
        let window = app.window_id();
        let viewport = ab_panel(
            app,
            root,
            "ab.scroll.viewport",
            LogicalRect::new(px(8.0), px(8.0), px(224.0), px(120.0)),
        );
        let handle = app
            .app_mut()
            .make_scroll(window, viewport, ScrollConfig::default())
            .expect("ab scroll container");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(224.0), px(400.0)))
            .expect("ab scroll content");
        for (index, (id, text)) in [
            ("ab.scroll.row0", "scroll row one glyph"),
            ("ab.scroll.row1", "scroll row two glyph"),
            ("ab.scroll.row2", "scroll row three glyph"),
            ("ab.scroll.row3", "scroll row four glyph"),
        ]
        .into_iter()
        .enumerate()
        {
            NodeBuilder::text(text, ab_text_style())
                .layout_override(LogicalRect::new(
                    px(8.0),
                    px(index as f32 * 28.0 + 6.0),
                    px(208.0),
                    px(24.0),
                ))
                .id(id)
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    viewport,
                )
                .expect("scroll text row");
        }
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(48.0)))
            .expect("ab scroll to");
    }

    fn ab_glyph_ops(app: &TestApp) -> (Vec<FrameOp>, Vec<GpuGlyphRun>) {
        let buffer = app
            .app()
            .window(app.window_id())
            .expect("window")
            .instance_buffer()
            .expect("inline window must keep its encoded instance buffer");
        (
            buffer.ops().to_vec(),
            bytemuck::cast_slice(buffer.runs_as_bytes()).to_vec(),
        )
    }

    fn ab_assert_run_headers(app: &TestApp, scene: AbClipScene) {
        let (ops, runs) = ab_glyph_ops(app);
        let mut checked = 0usize;
        for op in &ops {
            let FrameOp::GlyphRun { run, scroll, .. } = *op else {
                continue;
            };
            let header = runs[run as usize];
            let clip_index =
                header.meta[0] & crate::paint::instance::GLYPH_RUN_META_CLIP_INDEX_MASK;
            let clip_depth = (header.meta[0]
                >> crate::paint::instance::GLYPH_RUN_META_CLIP_DEPTH_SHIFT)
                & crate::paint::instance::GLYPH_RUN_META_CLIP_DEPTH_MASK;
            let quads = header.meta[1] & crate::paint::instance::GLYPH_RUN_META_QUAD_COUNT_MASK;
            assert!(
                quads > 0,
                "{} 的 run 必须真的带字形 quad（不能空跑）",
                scene.name()
            );
            match scene {
                AbClipScene::Scroll => {
                    assert!(
                        clip_index == 0,
                        "scroll 容器不产生 clip 链项：视口裁剪走 payload.scroll_clip，run 头必须是 0"
                    );
                }
                AbClipScene::Rect | AbClipScene::Rounded => {
                    assert!(
                        clip_index > 0,
                        "{} 的 run 头必须登记非零 clip_index（文字必须真的落在 clip 容器内）",
                        scene.name()
                    );
                }
            }
            match scene {
                AbClipScene::Rect => {
                    assert_eq!(clip_depth, 1, "rect clip 只占一层 clip（矩形合并项）");
                    assert_eq!(
                        header.clip_rect,
                        [8.0, 8.0, 120.0, 80.0],
                        "rect clip 的 run 头 clip_rect 必须收紧到容器矩形"
                    );
                }
                AbClipScene::Rounded => {
                    assert_eq!(
                        clip_depth, 1,
                        "圆角裁剪节点的链项被包含它的 Bounds 父项预合成为单条 ClipItem"
                    );
                    assert_eq!(
                        header.clip_rect,
                        [24.0, 24.0, 120.0, 64.0],
                        "圆角 clip 的 run 头 clip_rect 必须收紧到裁剪容器矩形"
                    );
                }
                AbClipScene::Scroll => {
                    assert_eq!(clip_depth, 0, "scroll 容器不占 clip 链层数");
                    assert_eq!(
                        header.clip_rect,
                        [f32::MIN, f32::MIN, f32::MAX, f32::MAX],
                        "无 clip 链的 run 头 clip_rect 必须是「不裁剪」哨兵"
                    );
                    assert!(
                        scroll > 0,
                        "scroll 文本的 FrameOp 必须指向非哨兵滚动槽（实际 {scroll}）"
                    );
                    let slots = app
                        .app()
                        .window(app.window_id())
                        .expect("window")
                        .scroll_slots();
                    let paint = slots[scroll as usize];
                    assert_eq!(
                        paint.offset,
                        LogicalPoint::new(px(0.0), px(48.0)),
                        "滚动槽必须记录实际滚动位移（scroll 语义由 GPU 逐 draw 叠加）"
                    );
                    assert_eq!(
                        (
                            paint.viewport.x0,
                            paint.viewport.y0,
                            paint.viewport.x1,
                            paint.viewport.y1
                        ),
                        (dp(8), dp(8), dp(232), dp(128)),
                        "滚动槽的视口矩形必须收紧到 scroll 容器（payload.scroll_clip 用它做 scissor）"
                    );
                }
            }
            checked += 1;
        }
        assert!(
            checked > 0,
            "{} 必须编码出至少一个 glyph run op（ops={ops:?}）",
            scene.name()
        );
    }

    fn ab_capture(
        scene: AbClipScene,
        case: SnapshotCase,
        verify_run_headers: bool,
    ) -> Result<SnapshotImage, GoldenError> {
        let mut app = ab_app(case);
        let window = app.window_id();
        match scene {
            AbClipScene::Rect => ab_build_text_in_rect_clip(&mut app),
            AbClipScene::Rounded => ab_build_text_in_rounded_clip(&mut app),
            AbClipScene::Scroll => ab_build_text_in_scroll(&mut app),
        }
        app.drain().map_err(|error| GoldenError::Frame {
            detail: SmolStr::new(error.to_string()),
        })?;
        if verify_run_headers {
            ab_assert_run_headers(&app, scene);
        }
        match scene {
            AbClipScene::Scroll => {
                let slots = app
                    .app()
                    .window(window)
                    .expect("window")
                    .scroll_slots()
                    .to_vec();
                app.read_pixels_with_painted_scroll(&slots)
                    .map_err(GoldenError::Snapshot)
            }
            AbClipScene::Rect | AbClipScene::Rounded => {
                app.snapshot(case).map_err(GoldenError::Snapshot)
            }
        }
    }

    fn pixel_cases() -> Vec<SnapshotCase> {
        let mut cases = Vec::with_capacity(16);
        let mut push = |scene: SnapshotScene, theme: SnapshotTheme, scale: f32| {
            cases.push(SnapshotCase {
                scene,
                theme,
                size: scene.size(),
                scale: DevicePixelRatio::new(scale).expect("scale"),
            });
        };
        for scale in [1.0, 1.25, 2.0] {
            for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
                push(SnapshotScene::Shapes, theme, scale);
            }
        }
        push(SnapshotScene::Shadow, SnapshotTheme::Light, 1.0);
        push(SnapshotScene::Gradient, SnapshotTheme::Light, 1.0);
        for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
            push(SnapshotScene::Colors, theme, 1.0);
        }
        for scale in [1.0, 2.0] {
            push(SnapshotScene::Image, SnapshotTheme::Light, scale);
        }
        push(SnapshotScene::ColorEmoji, SnapshotTheme::Light, 1.0);
        push(SnapshotScene::Clip, SnapshotTheme::Light, 1.0);
        push(SnapshotScene::ClipSubpixel, SnapshotTheme::Light, 1.0);
        push(SnapshotScene::Text, SnapshotTheme::Light, 1.0);
        cases
    }

    #[test]
    fn the_glyph_run_pipeline_is_byte_identical_to_the_legacy_instance_path() {
        let _guard = super::gpu_guard();
        let cases = pixel_cases();
        let mut compared = 0usize;
        for case in cases {
            let run_pipeline = match super::capture(case) {
                Ok(image) => image,
                Err(error) if ab_gpu_failure(&error) => {
                    skip_unsupported_gpu("glyph-run A/B", case, &error);
                    return;
                }
                Err(error) => panic!("glyph-run A/B capture {}: {error}", case.golden_name()),
            };
            let legacy = {
                let _legacy = LegacyGlyphInstances::engage();
                match super::capture(case) {
                    Ok(image) => image,
                    Err(error) if ab_gpu_failure(&error) => {
                        skip_unsupported_gpu("legacy A/B", case, &error);
                        return;
                    }
                    Err(error) => panic!("legacy A/B capture {}: {error}", case.golden_name()),
                }
            };
            let diff = compare(&run_pipeline, &legacy, Tolerance::EXACT)
                .unwrap_or_else(|error| panic!("glyph-run A/B {}: {error}", case.golden_name()));
            assert_eq!(
                diff.mismatched_pixels,
                0,
                "{} 的 run 管线必须与 128 B 实例路径逐字节一致（max channel diff {}）",
                case.golden_name(),
                diff.max_channel_diff
            );
            assert!(
                diff.compared_pixels > 0,
                "{} 必须真的比较过像素",
                case.golden_name()
            );
            compared += 1;
        }
        assert_eq!(compared, 16, "A/B 必须覆盖 16 个快照用例");
    }

    #[test]
    fn the_glyph_run_pipeline_matches_the_legacy_path_across_text_dpr_and_themes() {
        let _guard = super::gpu_guard();
        let mut cases = Vec::with_capacity(8);
        for scale in [1.0, 1.25, 2.0] {
            for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
                cases.push(SnapshotCase {
                    scene: SnapshotScene::Text,
                    theme,
                    size: SnapshotScene::Text.size(),
                    scale: DevicePixelRatio::new(scale).expect("scale"),
                });
            }
        }
        for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
            cases.push(SnapshotCase {
                scene: SnapshotScene::ColorEmoji,
                theme,
                size: SnapshotScene::ColorEmoji.size(),
                scale: DevicePixelRatio::ONE,
            });
        }
        let mut compared = 0usize;
        for case in cases {
            let run_pipeline = match super::capture(case) {
                Ok(image) => image,
                Err(error) if ab_gpu_failure(&error) => {
                    skip_unsupported_gpu("glyph-run text A/B", case, &error);
                    return;
                }
                Err(error) => panic!("glyph-run text A/B capture {}: {error}", case.golden_name()),
            };
            let legacy = {
                let _legacy = LegacyGlyphInstances::engage();
                match super::capture(case) {
                    Ok(image) => image,
                    Err(error) if ab_gpu_failure(&error) => {
                        skip_unsupported_gpu("legacy text A/B", case, &error);
                        return;
                    }
                    Err(error) => panic!("legacy text A/B capture {}: {error}", case.golden_name()),
                }
            };
            let diff = compare(&run_pipeline, &legacy, Tolerance::EXACT).unwrap_or_else(|error| {
                panic!("glyph-run text A/B {}: {error}", case.golden_name())
            });
            assert_eq!(
                diff.mismatched_pixels,
                0,
                "{} 的 run 管线必须与 128 B 实例路径逐字节一致",
                case.golden_name()
            );
            compared += 1;
        }
        assert_eq!(
            compared, 8,
            "文本 A/B 必须覆盖 8 个 DPR × 主题/彩色字形用例"
        );
    }

    #[test]
    fn the_glyph_run_pipeline_matches_the_legacy_path_inside_clips_and_scroll() {
        let _guard = super::gpu_guard();
        let mut compared = 0usize;
        for scene in [AbClipScene::Rect, AbClipScene::Rounded, AbClipScene::Scroll] {
            let case = SnapshotCase {
                scene: SnapshotScene::Text,
                theme: SnapshotTheme::Light,
                size: SnapshotScene::Text.size(),
                scale: DevicePixelRatio::ONE,
            };
            let run_pipeline = match ab_capture(scene, case, true) {
                Ok(image) => image,
                Err(error) if ab_gpu_failure(&error) => {
                    skip_unsupported_gpu(&format!("glyph-run {} A/B", scene.name()), case, &error);
                    return;
                }
                Err(error) => panic!("glyph-run {} A/B: {error}", scene.name()),
            };
            let legacy = {
                let _legacy = LegacyGlyphInstances::engage();
                match ab_capture(scene, case, false) {
                    Ok(image) => image,
                    Err(error) if ab_gpu_failure(&error) => {
                        skip_unsupported_gpu(&format!("legacy {} A/B", scene.name()), case, &error);
                        return;
                    }
                    Err(error) => panic!("legacy {} A/B: {error}", scene.name()),
                }
            };
            let diff = compare(&run_pipeline, &legacy, Tolerance::EXACT)
                .unwrap_or_else(|error| panic!("glyph-run {} A/B: {error}", scene.name()));
            assert_eq!(
                diff.mismatched_pixels,
                0,
                "{} 的 run 管线必须与 128 B 实例路径逐字节一致（max channel diff {}）",
                scene.name(),
                diff.max_channel_diff
            );
            assert!(
                diff.compared_pixels > 0,
                "{} 必须真的比较过像素",
                scene.name()
            );
            compared += 1;
        }
        assert_eq!(
            compared, 3,
            "A/B 必须覆盖 rect clip / rounded clip / scroll 三个新用例"
        );
    }
}
