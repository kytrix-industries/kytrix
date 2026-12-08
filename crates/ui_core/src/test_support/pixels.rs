use crate::{
    app::App,
    error::{EngineError, PixelHarnessCause},
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp},
    paint::atlas::AtlasKind,
    render::{
        DirtyRects,
        backend::compositor::GpuRenderer,
        compositor::{FramePlan, Plan},
        timer::FrameTimings,
    },
    test_support::{
        record::FrameRecord,
        snapshot::{SnapshotError, SnapshotImage},
    },
    window::{FrameIndex, Window, WindowId},
};

pub type ScrollSlot = (LogicalPoint, DeviceRect);

pub fn render_offscreen(
    app: &App,
    window: &Window,
    size: (u32, u32),
    scale: DevicePixelRatio,
    _scroll: &[ScrollSlot],
) -> Result<SnapshotImage, EngineError> {
    render_offscreen_scene(app, window, size, scale, std::time::Instant::now())
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn render_offscreen_scene(
    app: &App,
    window: &Window,
    size: (u32, u32),
    scale: DevicePixelRatio,
    now: std::time::Instant,
) -> Result<SnapshotImage, EngineError> {
    let scene = window
        .pending_scene()
        .cloned()
        .ok_or(EngineError::PixelHarness {
            cause: PixelHarnessCause::NoCommittedFrame,
        })?;
    let mut renderer = offscreen_gpu(size)?;
    renderer.set_scale(scale.factor());
    upload_atlases(app, &mut renderer);
    let expanded = crate::render::compose::expand_at(&scene, now)?;
    let mut frame = FramePlan::new(Plan::Full, true);
    let mut timings = FrameTimings::new();
    renderer.submit_snapshot(
        FrameIndex::from_raw(1),
        &expanded.payload,
        &mut frame,
        &mut timings,
    )?;
    readback(&mut renderer)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PixelFrame {
    Idle,
    Full(SnapshotImage),
    Incremental {
        pixels: SnapshotImage,
        damage: Vec<DeviceRect>,
    },
}

pub struct PersistentPixels {
    renderer: GpuRenderer,
    surface: (u32, u32),
}

impl PersistentPixels {
    pub fn new(app: &App, window: WindowId) -> Result<Self, EngineError> {
        let target = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?;
        let surface = covering_size(target)?;
        Ok(Self {
            renderer: {
                let mut renderer = offscreen_gpu(surface)?;
                renderer.set_scale(target.device_pixel_ratio().factor());
                renderer
            },
            surface,
        })
    }

    pub fn present(&mut self, app: &App, window: WindowId) -> Result<PixelFrame, EngineError> {
        let target = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?;
        let record = target.record().ok_or(EngineError::PixelHarness {
            cause: PixelHarnessCause::NoCommittedFrame,
        })?;
        self.present_record(app, window, record)
    }

    pub fn present_record(
        &mut self,
        app: &App,
        window: WindowId,
        record: &FrameRecord,
    ) -> Result<PixelFrame, EngineError> {
        self.present_record_at(app, window, record, app.frame_time())
    }

    pub(crate) fn present_record_at(
        &mut self,
        app: &App,
        window: WindowId,
        record: &FrameRecord,
        at: std::time::Instant,
    ) -> Result<PixelFrame, EngineError> {
        let target = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?;
        if !record.rendered {
            return Ok(PixelFrame::Idle);
        }
        if covering_size(target)? != self.surface {
            return Err(EngineError::PixelHarness {
                cause: PixelHarnessCause::SurfaceResized,
            });
        }
        let scene = target.pending_scene().ok_or(EngineError::PixelHarness {
            cause: PixelHarnessCause::NoCommittedFrame,
        })?;
        let expanded = crate::render::compose::expand_at(scene, at)?;
        let plan = match expanded.plan {
            Plan::Idle => Plan::Full,
            plan => plan,
        };
        let damage = match plan {
            Plan::Partial(rects) => rects.as_slice().to_vec(),
            Plan::Idle | Plan::Full => record.damage.clone(),
        };
        upload_atlases(app, &mut self.renderer);
        let fresh = self.renderer.is_fresh();
        let mut frame = FramePlan::new(plan, fresh);
        let mut timings = FrameTimings::new();
        self.renderer.submit_snapshot(
            record.frame_index,
            &expanded.payload,
            &mut frame,
            &mut timings,
        )?;
        let pixels = readback(&mut self.renderer)?;
        Ok(match (fresh, plan) {
            (false, Plan::Partial(_)) => PixelFrame::Incremental { pixels, damage },
            _ => PixelFrame::Full(pixels),
        })
    }

    pub fn readback(&mut self) -> Result<SnapshotImage, EngineError> {
        readback(&mut self.renderer)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelDiff {
    pub span: u8,
    pub at: (u32, u32),
}

#[cfg(test)]
pub(crate) fn archive_snapshot(name: &str, image: &SnapshotImage) -> std::path::PathBuf {
    let root = std::env::var("M4_05C_ARTIFACTS").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.docs/exec/tasks/M4-05c-pixels")
            .to_string_lossy()
            .into_owned()
    });
    let directory = std::path::Path::new(&root);
    std::fs::create_dir_all(directory).expect("像素产物目录必须可创建");
    let rgba = image::RgbaImage::from_raw(image.width, image.height, image.rgba8.clone())
        .expect("像素回读尺寸与缓冲区必须匹配");
    let path = directory.join(name);
    rgba.save(&path).expect("像素产物必须可写");
    path
}

#[must_use]
pub fn compare_pixels(
    reference: &SnapshotImage,
    actual: &SnapshotImage,
    excluded: &[DeviceRect],
) -> PixelDiff {
    assert_eq!(
        (reference.width, reference.height),
        (actual.width, actual.height),
        "pixel comparison needs matching readback sizes"
    );
    let excluded: Vec<(u32, u32, u32, u32)> = excluded
        .iter()
        .map(|rect| {
            (
                rect.x0.value().max(0) as u32,
                rect.y0.value().max(0) as u32,
                rect.x1.value().max(0) as u32,
                rect.y1.value().max(0) as u32,
            )
        })
        .collect();
    let mut diff = PixelDiff::default();
    for y in 0..actual.height {
        for x in 0..actual.width {
            if excluded
                .iter()
                .any(|(x0, y0, x1, y1)| x >= *x0 && x < *x1 && y >= *y0 && y < *y1)
            {
                continue;
            }
            let span = channel_span(pixel(reference, x, y), pixel(actual, x, y));
            if span > diff.span {
                diff = PixelDiff { span, at: (x, y) };
            }
        }
    }
    diff
}

#[must_use]
pub fn changed_pixels(
    before: &SnapshotImage,
    after: &SnapshotImage,
    damage: &[DeviceRect],
    padding: u32,
) -> u32 {
    assert_eq!(
        (before.width, before.height),
        (after.width, after.height),
        "changed-pixel accounting needs matching readback sizes"
    );
    let damaged: Vec<(u32, u32, u32, u32)> = damage
        .iter()
        .map(|rect| {
            (
                rect.x0.value().max(0) as u32,
                rect.y0.value().max(0) as u32,
                rect.x1.value().max(0) as u32,
                rect.y1.value().max(0) as u32,
            )
        })
        .collect();
    let mut outside = 0;
    for y in 0..after.height {
        for x in 0..after.width {
            if pixel(before, x, y) == pixel(after, x, y) {
                continue;
            }
            let covered = damaged.iter().any(|(x0, y0, x1, y1)| {
                x.saturating_add(padding) >= *x0
                    && y.saturating_add(padding) >= *y0
                    && x < x1.saturating_add(padding)
                    && y < y1.saturating_add(padding)
            });
            if !covered {
                outside += 1;
            }
        }
    }
    outside
}

fn covering_size(window: &Window) -> Result<(u32, u32), EngineError> {
    let scale = window.device_pixel_ratio();
    let surface = scale.to_covering_device_rect(LogicalRect::from_origin_size(
        LogicalPoint::ZERO,
        window.size(),
    ));
    let width = surface.width().max(dp(1)).value();
    let height = surface.height().max(dp(1)).value();
    u32::try_from(width)
        .ok()
        .zip(u32::try_from(height).ok())
        .ok_or(EngineError::PixelHarness {
            cause: PixelHarnessCause::UnrepresentableSurface,
        })
}

fn readback(renderer: &mut GpuRenderer) -> Result<SnapshotImage, EngineError> {
    let image = renderer.readback()?;
    Ok(SnapshotImage {
        width: image.width,
        height: image.height,
        rgba8: image.rgba8,
    })
}

fn upload_atlases(app: &App, renderer: &mut GpuRenderer) {
    upload_glyph_layers(renderer, AtlasKind::Glyph, &app.glyph_page_pixels_all());
    upload_glyph_layers(
        renderer,
        AtlasKind::ColorGlyph,
        &app.color_glyph_page_pixels_all(),
    );
    let image_pages = app.resource_page_pixels_all();
    let image_layers = u32::try_from(image_pages.len()).expect("image page count fits u32");
    for (layer, (image_page, image_pixels)) in image_pages.into_iter().enumerate() {
        renderer.queue_atlas_upload(
            AtlasKind::Image,
            layer as u16,
            crate::render::AtlasArraySpec {
                page: image_page.0,
                layers: image_layers,
            },
            image_pixels.to_vec(),
            DirtyRects::full(),
        );
    }
}

fn upload_glyph_layers(
    renderer: &mut GpuRenderer,
    kind: AtlasKind,
    pages: &[((u32, u32), Vec<u8>)],
) {
    let layers = u32::try_from(pages.len()).expect("glyph page count fits u32");
    for (layer, (page, pixels)) in pages.iter().enumerate() {
        renderer.queue_atlas_upload(
            kind,
            u16::try_from(layer).expect("glyph layer fits u16"),
            crate::render::AtlasArraySpec {
                page: page.0,
                layers,
            },
            pixels.clone(),
            DirtyRects::full(),
        );
    }
}

fn offscreen_gpu(size: (u32, u32)) -> Result<GpuRenderer, EngineError> {
    #[cfg(windows)]
    {
        GpuRenderer::new_warp_offscreen(size)
    }
    #[cfg(not(windows))]
    {
        GpuRenderer::new_offscreen(size)
    }
}

#[must_use]
pub fn pixel(image: &SnapshotImage, x: u32, y: u32) -> [u8; 4] {
    assert!(
        x < image.width && y < image.height,
        "pixel ({x},{y}) out of bounds ({}x{})",
        image.width,
        image.height
    );
    let offset = ((y as usize) * (image.width as usize) + (x as usize)) * 4;
    image.rgba8[offset..offset + 4]
        .try_into()
        .expect("4 bytes per pixel")
}

#[must_use]
pub fn channel_span(a: [u8; 4], b: [u8; 4]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

#[must_use]
pub fn region_max_span(
    image: &SnapshotImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    expected: [u8; 4],
) -> u8 {
    let mut span = 0;
    for y in y0..=y1 {
        for x in x0..=x1 {
            span = span.max(channel_span(pixel(image, x, y), expected));
        }
    }
    span
}

#[must_use]
pub fn region_diff(
    before: &SnapshotImage,
    after: &SnapshotImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> u8 {
    assert_eq!(
        (before.width, before.height),
        (after.width, after.height),
        "readback sizes must not drift between frames"
    );
    let mut span = 0;
    for y in y0..=y1 {
        for x in x0..=x1 {
            span = span.max(channel_span(pixel(before, x, y), pixel(after, x, y)));
        }
    }
    span
}

#[must_use]
pub fn count_pixels(
    image: &SnapshotImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    predicate: impl Fn([u8; 4]) -> bool,
) -> u32 {
    let mut count = 0;
    for y in y0..=y1 {
        for x in x0..=x1 {
            if predicate(pixel(image, x, y)) {
                count += 1;
            }
        }
    }
    count
}

#[must_use]
pub fn describe_error(error: &SnapshotError) -> String {
    match error {
        SnapshotError::NoRenderer => String::from("no renderer in this build"),
        SnapshotError::Gpu { detail } => format!("gpu: {detail}"),
        SnapshotError::Frame { detail } => format!("frame: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        PersistentPixels, PixelFrame, changed_pixels, compare_pixels, covering_size, offscreen_gpu,
        pixel, readback, region_diff, render_offscreen_scene, upload_atlases,
    };
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{
            DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, Vec2, dp, px,
        },
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            canvas::Canvas,
            color::Color,
            geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
            primitive::{Border, Gradient, GradientKind, Path},
            style::{PaintSpec, ShadowSpec, Shadows, StylePatch},
            style_builder::StyleBuilder,
        },
        render::{
            compositor::{FramePlan, Plan},
            frame::FramePayload,
            timer::FrameTimings,
        },
        test_support::{
            app::TestApp,
            record::FrameRecord,
            snapshot::{SnapshotImage, gpu_guard},
        },
        text::{TextAlign, TextStylePatch},
        window::FrameIndex,
    };

    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const DAMAGE_PAD: u32 = 1;

    fn commit_frame_at(app: &mut TestApp, deadline: Instant) {
        let window = app.window_id();
        let period = Duration::from_millis(8);
        let clock = app
            .app()
            .window(window)
            .expect("窗口")
            .frame_clock()
            .clone();
        assert!(clock.request_frame());
        assert!(clock.note_vsync(deadline - period, period));
        let built = app
            .app_mut()
            .begin_frame_tick()
            .expect("begin frame tick")
            .built;
        assert!(built > 0, "显式 deadline 必须构建一帧");
    }

    fn attach_handoff_sink(app: &mut TestApp) {
        let window = app.window_id();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(crate::test_support::recording_sink::recording_sink());
    }
    fn white() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        }
    }

    fn blue() -> PaintSpec {
        PaintSpec {
            background: Color::srgb(0.0, 0.0, 1.0, 1.0),
            ..PaintSpec::default()
        }
    }

    fn backdrop(app: &mut TestApp) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let size = app.app().window(window).expect("窗口").size();
        let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
        mount(app, root, bounds, white())
    }

    fn mount(app: &mut TestApp, parent: NodeId, bounds: LogicalRect, paint: PaintSpec) -> NodeId {
        let window = app.window_id();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        NodeBuilder::boxed()
            .layout_override(bounds)
            .paint(paint)
            .build(tree, parent)
            .expect("节点")
    }

    fn remove(app: &mut TestApp, node: NodeId) {
        let window = app.window_id();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .remove(node)
            .expect("移除节点");
    }

    fn drain(app: &mut TestApp) -> FrameRecord {
        app.drain().expect("帧").clone()
    }

    fn idle(app: &mut TestApp) -> bool {
        !drain(app).rendered
    }

    fn device_rect(app: &TestApp, bounds: LogicalRect) -> DeviceRect {
        let window = app.app().window(app.window_id()).expect("窗口");
        window.device_pixel_ratio().to_covering_device_rect(bounds)
    }

    fn damage_covers(damage: &[DeviceRect], area: DeviceRect) -> bool {
        damage.iter().any(|rect| {
            rect.x0 <= area.x0 && rect.y0 <= area.y0 && rect.x1 >= area.x1 && rect.y1 >= area.y1
        })
    }

    fn baseline(app: &TestApp) -> SnapshotImage {
        app.read_pixels().expect("WARP / Metal / lavapipe 离屏读回")
    }

    fn offscreen_at(
        app: &TestApp,
        window: crate::window::WindowId,
        deadline: Instant,
    ) -> SnapshotImage {
        let window_ref = app.app().window(window).expect("窗口");
        let size = covering_size(window_ref).expect("尺寸");
        let scale = window_ref.device_pixel_ratio();
        render_offscreen_scene(app.app(), window_ref, size, scale, deadline).expect("离屏读回")
    }

    fn harness(app: &TestApp) -> PersistentPixels {
        PersistentPixels::new(app.app(), app.window_id()).expect("持久像素目标")
    }

    fn replay(app: &TestApp, pixels: &mut PersistentPixels) -> PixelFrame {
        pixels
            .present(app.app(), app.window_id())
            .expect("持久增量帧")
    }

    fn replay_record(
        app: &TestApp,
        pixels: &mut PersistentPixels,
        record: &FrameRecord,
    ) -> PixelFrame {
        pixels
            .present_record(app.app(), app.window_id(), record)
            .expect("重放帧记录")
    }

    fn pixels_of(frame: &PixelFrame) -> &SnapshotImage {
        match frame {
            PixelFrame::Full(pixels) | PixelFrame::Incremental { pixels, .. } => pixels,
            PixelFrame::Idle => panic!("空闲帧没有像素"),
        }
    }

    fn assert_incremental(frame: &PixelFrame) {
        assert!(
            matches!(frame, PixelFrame::Incremental { .. }),
            "该帧必须走持久目标的 damage scissor 增量通路"
        );
    }

    fn assert_matches_baseline(frame: &PixelFrame, app: &TestApp, excluded: &[DeviceRect]) {
        let diff = compare_pixels(&baseline(app), pixels_of(frame), excluded);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "增量像素必须与整帧基线一致：span={} at {:?}（排除 {} 个矩形）",
            diff.span,
            diff.at,
            excluded.len()
        );
    }

    fn assert_baseline_opaque(app: &TestApp) {
        let baseline = baseline(app);
        let width = baseline.width;
        let height = baseline.height;
        let rgba = baseline.rgba8.as_chunks::<4>().0;
        let translucent: Vec<(u32, u32, u8)> = rgba
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry[3] < 255)
            .map(|(index, entry)| (index as u32 % width, index as u32 / width, entry[3]))
            .filter(|(x, y, _)| *x + 1 < width && *y + 1 < height)
            .collect();
        assert!(
            translucent.is_empty(),
            "基线内容区必须完全不透明（半透明像素 {:?}）：否则增量重绘在覆盖边缘会累积 alpha",
            translucent
        );
    }

    fn point_inside(bounds: LogicalRect) -> (u32, u32) {
        (
            (bounds.origin.x + bounds.size.width / 2.0).value() as u32,
            (bounds.origin.y + bounds.size.height / 2.0).value() as u32,
        )
    }

    fn pixel_at(pixels: &SnapshotImage, point: (u32, u32)) -> [u8; 4] {
        pixel(pixels, point.0, point.1)
    }

    fn register_triangle_geometry(app: &mut TestApp, bounds: LogicalRect) -> GeometryId {
        let points = [[0.0f32, 0.0, -1.0], [20.0, 0.0, -1.0], [0.0, 10.0, -1.0]];
        let vertex_bytes: Vec<u8> = points
            .iter()
            .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
            .collect();
        app.app_mut()
            .geometry_mut()
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertex_bytes),
                index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds,
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册三角形几何")
    }

    fn assert_changes_within_damage(before: &SnapshotImage, frame: &PixelFrame) {
        let PixelFrame::Incremental { pixels, damage } = frame else {
            panic!("只有增量帧才能断言「变化像素 ⊆ damage」");
        };
        let outside = changed_pixels(before, pixels, damage, DAMAGE_PAD);
        assert_eq!(
            outside, 0,
            "变化像素必须全部落在 damage 内（damage={damage:?}）"
        );
    }

    #[test]
    fn the_persistent_target_repaints_the_planned_damage_set() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let box_bounds = LogicalRect::new(px(40.0), px(40.0), px(40.0), px(40.0));
        let box_node = mount(&mut app, root, box_bounds, blue());
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        let first = replay_record(&app, &mut pixels, &record);
        assert!(
            matches!(first, PixelFrame::Full(_)),
            "首帧必须整帧建立持久目标"
        );
        assert_baseline_opaque(&app);
        assert_eq!(
            pixel_at(pixels_of(&first), point_inside(box_bounds)),
            BLUE,
            "方块必须画进持久目标"
        );

        remove(&mut app, box_node);
        let removed = drain(&mut app);
        assert!(!removed.damage_full, "移除单节点不得整帧");
        let old_area = device_rect(&app, box_bounds);
        assert!(
            damage_covers(&removed.damage, old_area),
            "移除节点的 damage 必须覆盖旧面积：{:?}",
            removed.damage
        );

        let healed = replay_record(&app, &mut pixels, &removed);
        assert_incremental(&healed);
        assert_changes_within_damage(&pixels_of(&first).clone(), &healed);
        assert_eq!(
            pixel_at(pixels_of(&healed), point_inside(box_bounds)),
            WHITE,
            "damage 覆盖旧面积后必须重绘成背景"
        );
        assert_matches_baseline(&healed, &app, &[]);
    }

    #[test]
    fn a_partial_frame_at_dpr_two_covers_only_the_damage() {
        let _guard = gpu_guard();
        let mut app = TestApp::with_scale(DevicePixelRatio::new(2.0).expect("2x"));
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let cell_bounds = LogicalRect::new(px(120.0), px(90.0), px(40.0), px(40.0));
        let tint = app.app_mut().signal(Color::srgb(0.0, 0.0, 1.0, 1.0));
        let cell = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(cell_bounds)
                .paint(blue())
                .bind_style(move |cx| StylePatch {
                    background: Some(*cx.read(&tint)),
                    ..StylePatch::default()
                })
                .build(tree, root)
                .expect("单元格")
        };
        let first = drain(&mut app);
        assert!(first.damage_full, "首帧必须整帧");
        let surface = app.app().window(window).expect("窗口").physical_surface();
        assert_eq!(surface, (1600, 1200), "DPR 2 的表面必须是 1600x1200");
        let full_bytes = u64::from(surface.0) * u64::from(surface.1) * 4;
        let device_bounds = device_rect(&app, cell_bounds);
        let center = (
            u32::try_from((device_bounds.x0.value() + device_bounds.x1.value()) / 2)
                .expect("设备中心 x"),
            u32::try_from((device_bounds.y0.value() + device_bounds.y1.value()) / 2)
                .expect("设备中心 y"),
        );

        let mut pixels = harness(&app);
        let baseline_frame = replay_record(&app, &mut pixels, &first);
        assert!(
            matches!(baseline_frame, PixelFrame::Full(_)),
            "首个持久帧必须整帧建立"
        );
        assert_baseline_opaque(&app);
        let before = pixels.readback().expect("读回");
        assert_eq!(pixel_at(&before, center), BLUE);

        assert!(app.app_mut().write(&tint, Color::srgb(1.0, 0.0, 0.0, 1.0)));
        let record = drain(&mut app);
        assert!(!record.damage_full, "单点颜色变化不得整帧");
        assert_eq!(
            record.damage.len(),
            1,
            "partial 帧必须只有一个 damage rect：{:?}",
            record.damage
        );
        let damage = record.damage[0];
        let damage_bytes = u64::try_from(damage.area()).unwrap_or(0) * 4;
        assert!(
            damage_bytes * 2 < full_bytes,
            "partial blit 必须 < 全屏 50%：{damage_bytes}B vs {full_bytes}B"
        );
        assert!(
            damage_covers(&record.damage, device_bounds),
            "damage 必须覆盖变化的单元格：{:?}",
            record.damage
        );
        let partial = replay_record(&app, &mut pixels, &record);
        assert_incremental(&partial);
        assert_changes_within_damage(&before, &partial);
        assert_matches_baseline(&partial, &app, &[]);
        assert_eq!(pixel_at(pixels_of(&partial), center), RED);
        assert_eq!(pixel_at(pixels_of(&partial), (8, 8)), WHITE);
        let _ = cell;
    }

    #[test]
    fn a_moved_node_keeps_the_persistent_target_free_of_stale_pixels() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let old = LogicalRect::new(px(100.0), px(100.0), px(120.0), px(80.0));
        let new = LogicalRect::new(px(400.0), px(200.0), px(120.0), px(80.0));
        let panel = mount(&mut app, root, old, blue());
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        let first = replay_record(&app, &mut pixels, &record);
        assert!(matches!(first, PixelFrame::Full(_)));
        assert_baseline_opaque(&app);
        let before_move = pixels.readback().expect("读回");

        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_layout_override(panel, Some(crate::layout::LayoutOverride::new(new)))
            .expect("移动面板");
        let moved = drain(&mut app);
        assert!(!moved.damage_full, "移动单节点不得整帧");
        assert!(
            damage_covers(&moved.damage, device_rect(&app, old)),
            "移动必须覆盖旧位置：{:?}",
            moved.damage
        );
        assert!(
            damage_covers(&moved.damage, device_rect(&app, new)),
            "移动必须覆盖新位置：{:?}",
            moved.damage
        );
        let opened = replay(&app, &mut pixels);
        assert_incremental(&opened);
        assert_changes_within_damage(&before_move, &opened);
        assert_matches_baseline(&opened, &app, &[]);
        assert_eq!(
            pixel_at(pixels_of(&opened), point_inside(old)),
            WHITE,
            "旧位置必须回到背景色"
        );
        assert_eq!(
            pixel_at(pixels_of(&opened), point_inside(new)),
            BLUE,
            "新位置必须画出面板"
        );

        for _ in 0..12 {
            app.advance(Duration::from_millis(16));
            assert!(idle(&mut app), "稳态不得持续出帧");
            assert_eq!(
                replay(&app, &mut pixels),
                PixelFrame::Idle,
                "空转帧不得触碰持久目标"
            );
        }
        assert_eq!(
            pixels.readback().expect("读回"),
            pixels_of(&opened).clone(),
            "空转期间持久目标像素必须逐字节不变"
        );
    }

    #[test]
    fn opening_settling_closing_and_reopening_a_panel_leaves_no_residue() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let places = [
            LogicalRect::new(px(420.0), px(120.0), px(284.0), px(300.0)),
            LogicalRect::new(px(140.0), px(220.0), px(284.0), px(300.0)),
            LogicalRect::new(px(430.0), px(90.0), px(284.0), px(300.0)),
            LogicalRect::new(px(180.0), px(150.0), px(284.0), px(300.0)),
        ];
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &record),
            PixelFrame::Full(_)
        ));
        assert_baseline_opaque(&app);
        for (round, place) in places.into_iter().enumerate() {
            let before = pixels.readback().expect("读回");
            let popup = mount(&mut app, root, place, blue());
            let opened_record = drain(&mut app);
            assert!(!opened_record.damage_full, "第 {round} 次打开不得整帧");
            let opened = replay(&app, &mut pixels);
            assert_incremental(&opened);
            assert_changes_within_damage(&before, &opened);
            assert_matches_baseline(&opened, &app, &[]);
            let center = (
                (place.origin.x + place.size.width / 2.0).value() as u32,
                (place.origin.y + place.size.height / 2.0).value() as u32,
            );
            assert_eq!(pixel(pixels_of(&opened), center.0, center.1), BLUE);

            for _ in 0..10 {
                app.advance(Duration::from_millis(16));
                assert!(idle(&mut app), "空转帧不得出帧");
                assert_eq!(replay(&app, &mut pixels), PixelFrame::Idle);
            }

            let before_close = pixels.readback().expect("读回");
            remove(&mut app, popup);
            let closed_record = drain(&mut app);
            assert!(!closed_record.damage_full, "第 {round} 次关闭不得整帧");
            assert!(
                damage_covers(&closed_record.damage, device_rect(&app, place)),
                "关闭必须覆盖旧面板面积：{:?}",
                closed_record.damage
            );
            let closed = replay(&app, &mut pixels);
            assert_incremental(&closed);
            assert_changes_within_damage(&before_close, &closed);
            assert_matches_baseline(&closed, &app, &[]);
            assert_eq!(
                pixel(pixels_of(&closed), center.0, center.1),
                WHITE,
                "关闭后旧面板中心必须回到背景色（第 {round} 次）"
            );
        }
        for _ in 0..4 {
            app.advance(Duration::from_millis(16));
            assert!(idle(&mut app));
        }
        assert_eq!(
            pixels.readback().expect("读回"),
            baseline(&app),
            "关闭 + 空转后持久目标必须与整帧基线逐字节一致"
        );
    }

    fn shadowed() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            shadows: Shadows::new([ShadowSpec {
                offset: LogicalPoint::new(px(0.0), px(4.0)),
                blur: px(12.0),
                spread: px(2.0),
                color: Color::BLACK.with_opacity(0.5),
            }]),
            ..PaintSpec::default()
        }
    }

    fn shadow_extent(bounds: LogicalRect) -> LogicalRect {
        let sigma = (12.0 * crate::paint::instance::SHADOW_SIGMA_SCALE)
            .max(crate::paint::instance::SHADOW_SIGMA_MIN);
        let pad = px(crate::paint::instance::SHADOW_PAD_SIGMAS * sigma + 1.0);
        bounds
            .outset(px(2.0))
            .translate(LogicalPoint::new(px(0.0), px(4.0)))
            .outset(pad)
    }

    fn absolute_at(bounds: LogicalRect) -> crate::paint::style::Style {
        StyleBuilder::new()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .size(bounds.size.width, bounds.size.height)
            .build()
    }

    fn mount_shadowed_canvas_subtree(
        app: &mut TestApp,
        parent: NodeId,
        bounds: LogicalRect,
    ) -> NodeId {
        let window = app.window_id();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(bounds))
            .paint(shadowed())
            .build(tree, parent)
            .expect("浮层子树");
        let local = LogicalRect::new(px(0.0), px(0.0), px(180.0), px(120.0));
        let mut canvas = crate::paint::canvas::Canvas::new(local);
        canvas.push_quad(crate::paint::primitive::Quad {
            bounds: LogicalRect::new(px(10.0), px(10.0), px(60.0), px(40.0)),
            corner_radius: [px(0.0); 4],
            paint: crate::paint::primitive::QuadPaint::Solid {
                fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
                border: None,
            },
        });
        NodeBuilder::canvas(canvas)
            .layout_override(LogicalRect::new(px(10.0), px(20.0), px(180.0), px(120.0)))
            .build(tree, group)
            .expect("画布子节点");
        group
    }

    #[test]
    fn adding_and_removing_a_shadowed_canvas_subtree_stays_incremental() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let probe = mount(
            &mut app,
            root,
            LogicalRect::new(px(40.0), px(40.0), px(60.0), px(40.0)),
            blue(),
        );
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &record),
            PixelFrame::Full(_)
        ));
        assert_baseline_opaque(&app);

        let bounds = LogicalRect::new(px(300.0), px(140.0), px(200.0), px(160.0));
        let subtree = mount_shadowed_canvas_subtree(&mut app, root, bounds);
        let added = drain(&mut app);
        assert!(!added.damage_full, "新增带阴影/Canvas 的子树不得整帧");
        assert!(
            damage_covers(&added.damage, device_rect(&app, shadow_extent(bounds))),
            "新增必须把绘制外延（含阴影 pad）放进 damage：{:?}",
            added.damage
        );
        let before_add = pixels.readback().expect("读回");
        let opened = replay(&app, &mut pixels);
        assert_incremental(&opened);
        assert_changes_within_damage(&before_add, &opened);
        assert_matches_baseline(&opened, &app, &[]);

        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_layout_override(
                probe,
                Some(crate::layout::LayoutOverride::new(LogicalRect::new(
                    px(120.0),
                    px(40.0),
                    px(60.0),
                    px(40.0),
                ))),
            )
            .expect("移动探针");
        let reuse = drain(&mut app);
        assert!(!reuse.damage_full, "新增后的局部改动不得整帧");
        let reuse_before = pixels.readback().expect("读回");
        let moved = replay(&app, &mut pixels);
        assert_incremental(&moved);
        assert_changes_within_damage(&reuse_before, &moved);
        assert_matches_baseline(&moved, &app, &[]);

        for _ in 0..8 {
            app.advance(Duration::from_millis(16));
            assert!(idle(&mut app));
            assert_eq!(replay(&app, &mut pixels), PixelFrame::Idle);
        }

        let before_remove = pixels.readback().expect("读回");
        remove(&mut app, subtree);
        let removed = drain(&mut app);
        assert!(!removed.damage_full, "移除带阴影/Canvas 的子树不得整帧");
        assert!(
            damage_covers(&removed.damage, device_rect(&app, shadow_extent(bounds))),
            "移除必须覆盖旧绘制外延（含阴影 pad）：{:?}",
            removed.damage
        );
        let closed = replay(&app, &mut pixels);
        assert_incremental(&closed);
        assert_changes_within_damage(&before_remove, &closed);
        assert_matches_baseline(&closed, &app, &[]);
        assert_eq!(
            pixel_at(pixels_of(&closed), point_inside(bounds)),
            WHITE,
            "移除后旧浮层中心必须回到背景"
        );

        app.advance(Duration::from_millis(16));
        assert!(idle(&mut app));
        assert_eq!(
            pixels.readback().expect("读回"),
            baseline(&app),
            "新增→复用→移除全程结束后持久目标必须与整帧基线逐字节一致"
        );
    }

    fn scroll_slots(app: &TestApp) -> Vec<crate::render::delta::ScrollSlotPaint> {
        let window = app.app().window(app.window_id()).expect("窗口");
        window.scroll_slots().to_vec()
    }

    fn expanded_baseline(app: &TestApp) -> SnapshotImage {
        let window = app.app().window(app.window_id()).expect("窗口");
        let size = covering_size(window).expect("可读回尺寸");
        let scale = window.device_pixel_ratio();
        render_offscreen_scene(app.app(), window, size, scale, std::time::Instant::now())
            .expect("expand→submit 读回")
    }

    #[test]
    fn a_scrolling_container_replays_incrementally_against_the_scroll_table() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let viewport = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(100.0))
                        .top(px(80.0))
                        .size(px(240.0), px(200.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("滚动容器")
        };
        let handle = app
            .app_mut()
            .make_scroll(
                window,
                viewport,
                crate::interaction::ScrollConfig::default(),
            )
            .expect("滚动容器登记");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(240.0), px(1200.0)))
            .expect("内容尺寸");
        let moving = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(20.0), px(320.0), px(100.0), px(40.0)))
                .paint(blue())
                .build(tree, viewport)
                .expect("滚动内容")
        };
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        let scroll_before = scroll_slots(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &record),
            PixelFrame::Full(_)
        ));
        assert_baseline_opaque(&app);

        let before_scroll = pixels.readback().expect("读回");
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚动");
        let scrolled = drain(&mut app);
        assert!(!scrolled.damage_full, "滚动容器滚动不得整帧");
        let scroll_after = scroll_slots(&app);
        assert_ne!(scroll_before, scroll_after, "滚动后槽位偏移必须变化");
        let scrolled_frame = replay(&app, &mut pixels);
        assert_incremental(&scrolled_frame);
        assert_changes_within_damage(&before_scroll, &scrolled_frame);
        let diff = compare_pixels(&expanded_baseline(&app), pixels_of(&scrolled_frame), &[]);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "滚动增量帧必须与整帧基线一致：span={} at {:?}",
            diff.span,
            diff.at
        );

        let before_move = pixels.readback().expect("读回");
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_layout_override(
                moving,
                Some(crate::layout::LayoutOverride::new(LogicalRect::new(
                    px(20.0),
                    px(400.0),
                    px(100.0),
                    px(40.0),
                ))),
            )
            .expect("移动滚动内容");
        let moved = drain(&mut app);
        assert!(!moved.damage_full, "滚动内容移动不得整帧");
        let old_screen = LogicalRect::new(px(120.0), px(100.0), px(100.0), px(40.0));
        let new_screen = LogicalRect::new(px(120.0), px(180.0), px(100.0), px(40.0));
        assert!(
            damage_covers(&moved.damage, device_rect(&app, old_screen)),
            "滚动内容移动必须覆盖旧屏幕位置：{:?}",
            moved.damage
        );
        assert!(
            damage_covers(&moved.damage, device_rect(&app, new_screen)),
            "滚动内容移动必须覆盖新屏幕位置：{:?}",
            moved.damage
        );
        let moved_frame = replay(&app, &mut pixels);
        assert_incremental(&moved_frame);
        assert_changes_within_damage(&before_move, &moved_frame);
        assert_eq!(
            pixel_at(pixels_of(&moved_frame), point_inside(old_screen)),
            WHITE,
            "滚动内容移动后旧屏幕位置必须回到背景"
        );
        assert_eq!(
            pixel_at(pixels_of(&moved_frame), point_inside(new_screen)),
            BLUE,
            "滚动内容移动后新屏幕位置必须绘制"
        );
        let diff = compare_pixels(&expanded_baseline(&app), pixels_of(&moved_frame), &[]);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "滚动内容移动后的增量帧必须与整帧基线一致：span={} at {:?}",
            diff.span,
            diff.at
        );
    }

    fn mount_scrolled_viewport(app: &mut TestApp) -> (NodeId, crate::interaction::ScrollHandle) {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let viewport = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(100.0))
                        .top(px(80.0))
                        .size(px(240.0), px(200.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("滚动容器")
        };
        let handle = app
            .app_mut()
            .make_scroll(
                window,
                viewport,
                crate::interaction::ScrollConfig::default(),
            )
            .expect("滚动容器登记");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(240.0), px(1200.0)))
            .expect("内容尺寸");
        (viewport, handle)
    }

    #[test]
    fn removing_a_direct_child_of_a_scrolled_container_damages_its_screen_position() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let (viewport, handle) = mount_scrolled_viewport(&mut app);
        let row_bounds = LogicalRect::new(px(20.0), px(320.0), px(100.0), px(40.0));
        let screen_bounds = LogicalRect::new(px(120.0), px(100.0), px(100.0), px(40.0));
        let row = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(row_bounds)
                .paint(blue())
                .build(tree, viewport)
                .expect("滚动行")
        };
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚动");
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &record),
            PixelFrame::Full(_)
        ));
        assert_baseline_opaque(&app);
        let before_remove = pixels.readback().expect("读回");
        assert_eq!(
            pixel_at(&before_remove, point_inside(screen_bounds)),
            BLUE,
            "前置条件：滚动 offset=300 时该行必须出现在屏幕 (120,100)"
        );

        remove(&mut app, row);
        let removed = drain(&mut app);
        assert!(!removed.damage_full, "删除滚动容器直接子节点不得整帧");
        assert!(
            damage_covers(&removed.damage, device_rect(&app, screen_bounds)),
            "删除滚动容器直接子节点必须覆盖其旧屏幕位置（含容器自身 scroll offset）：{:?}",
            removed.damage
        );
        let closed = replay(&app, &mut pixels);
        assert_incremental(&closed);
        assert_changes_within_damage(&before_remove, &closed);
        assert_matches_baseline(&closed, &app, &[]);
        assert_eq!(
            pixel_at(pixels_of(&closed), point_inside(screen_bounds)),
            WHITE,
            "删除后旧行位置必须回到背景"
        );
    }

    #[test]
    fn a_painted_layer_composites_in_op_stream_order_and_animates_its_alpha() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let under = mount(
            &mut app,
            root,
            LogicalRect::new(px(100.0), px(100.0), px(30.0), px(30.0)),
            PaintSpec {
                background: Color::srgb(1.0, 1.0, 0.0, 1.0),
                ..PaintSpec::default()
            },
        );
        assert!(under.index() != u32::MAX);
        let opacity = app.app_mut().signal(0.5f32);
        let _group = mount_overlap_group(&mut app, &opacity);
        let _over = mount(
            &mut app,
            root,
            LogicalRect::new(px(140.0), px(140.0), px(40.0), px(40.0)),
            blue(),
        );
        let first = drain(&mut app);
        assert!(first.rendered, "首帧必须渲染");
        let layers = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layers()
            .published();
        assert_eq!(layers.len(), 1, "重叠组必须真的产出一层（不是零层烘焙）");
        assert_eq!(layers[0].composite, 0.5, "层合成 α 必须来自组 opacity");

        let pixels = baseline(&app);
        assert_eq!(
            pixel(&pixels, 150, 150),
            BLUE,
            "层之后画的不透明 unlayered quad 必须在层合成之上（z 序 in-stream）"
        );
        let red_only = pixel(&pixels, 170, 110);
        assert!(
            red_only[0] == 255
                && (185..=191).contains(&red_only[1])
                && (185..=191).contains(&red_only[2]),
            "组内红块 α=0.5 over 白底 ⇒ (255,188,188)，实际 {red_only:?}"
        );
        let overlap = pixel(&pixels, 135, 135);
        assert!(
            overlap[1] == 255
                && (185..=191).contains(&overlap[0])
                && (185..=191).contains(&overlap[2]),
            "组内绿盖红在 target 内仍是 1.0，合成 0.5 ⇒ (188,255,188)，实际 {overlap:?}"
        );
        let tinted = pixel(&pixels, 110, 110);
        assert!(
            tinted[0] == 255 && (185..=191).contains(&tinted[1]) && tinted[2] <= 2,
            "层之前画的黄块必须被 0.5 α 的红盖住 ⇒ (255,188,0)，实际 {tinted:?}"
        );

        let baked = baked_reference_pixels();
        let baked_overlap = pixel(&baked, 135, 135);
        assert!(
            baked_overlap[1].abs_diff(overlap[1]) > 16,
            "回退对照：逐图元 α 烘焙在重叠区过冲（0.5 over 0.5 = 0.75），离屏层必须是 0.5；baked={baked_overlap:?} layered={overlap:?}"
        );
        let baked_red_only = pixel(&baked, 170, 110);
        assert!(
            baked_red_only
                .iter()
                .zip(red_only.iter())
                .all(|(a, b)| a.abs_diff(*b) <= 1),
            "回退对照：非重叠区域两条路径必须逐通道一致 baked={baked_red_only:?} layered={red_only:?}"
        );

        assert!(app.app_mut().write(&opacity, 0.25));
        let second = drain(&mut app);
        assert!(second.rendered, "α 动画帧必须渲染");
        assert!(!second.damage_full, "α 动画不得整帧");
        let layers = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layers()
            .published();
        assert_eq!(layers.len(), 1, "α 动画不得拆层");
        assert_eq!(layers[0].composite, 0.25, "α 动画只改合成系数");

        let animated = baseline(&app);
        let moved_red = pixel(&animated, 170, 110);
        assert!(
            moved_red[0] == 255
                && (222..=228).contains(&moved_red[1])
                && (222..=228).contains(&moved_red[2]),
            "第二帧 α=0.25 over 白底 ⇒ (255,225,225)，实际 {moved_red:?}"
        );
        assert_eq!(
            pixel(&animated, 150, 150),
            BLUE,
            "α 动画后 z 序不得回退（层之后的 unlayered 仍在上）"
        );
        assert_ne!(
            pixel(&animated, 135, 135),
            overlap,
            "α 动画两帧的重叠区像素必须变化"
        );
    }

    fn mount_overlap_group(
        app: &mut TestApp,
        opacity: &crate::node::signal::Signal<f32>,
    ) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let source = *opacity;
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(100.0),
                px(100.0),
                px(100.0),
                px(100.0),
            )))
            .bind_style(move |cx| crate::paint::style::StylePatch {
                opacity: Some(*cx.read(&source)),
                ..crate::paint::style::StylePatch::default()
            })
            .build(tree, root)
            .expect("组");
        for (bounds, fill) in [
            (
                LogicalRect::new(px(0.0), px(0.0), px(80.0), px(80.0)),
                Color::srgb(1.0, 0.0, 0.0, 1.0),
            ),
            (
                LogicalRect::new(px(20.0), px(20.0), px(80.0), px(80.0)),
                Color::srgb(0.0, 1.0, 0.0, 1.0),
            ),
        ] {
            NodeBuilder::boxed()
                .style(absolute_at(bounds))
                .paint(PaintSpec {
                    background: fill,
                    ..PaintSpec::default()
                })
                .build(tree, group)
                .expect("组子节点");
        }
        group
    }

    fn baked_reference_pixels() -> SnapshotImage {
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        for (bounds, fill) in [
            (
                LogicalRect::new(px(100.0), px(100.0), px(80.0), px(80.0)),
                Color::srgb(1.0, 0.0, 0.0, 1.0),
            ),
            (
                LogicalRect::new(px(120.0), px(120.0), px(80.0), px(80.0)),
                Color::srgb(0.0, 1.0, 0.0, 1.0),
            ),
        ] {
            NodeBuilder::boxed()
                .style(absolute_at(bounds))
                .bind_style(|_| crate::paint::style::StylePatch {
                    opacity: Some(0.5),
                    ..crate::paint::style::StylePatch::default()
                })
                .paint(PaintSpec {
                    background: fill,
                    ..PaintSpec::default()
                })
                .build(tree, root)
                .expect("烘焙参考节点");
        }
        drain(&mut app);
        let layers = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layers()
            .published();
        assert!(
            layers.is_empty(),
            "逐图元 α 参考场景不得产层（否则不是回退对照）"
        );
        app.read_pixels().expect("烘焙参考读回")
    }

    #[test]
    fn a_path_canvas_on_an_incremental_frame_renders_inside_the_damage() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let record = drain(&mut app);
        let mut pixels = harness(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &record),
            PixelFrame::Full(_)
        ));
        assert_baseline_opaque(&app);

        let local = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(10.0));
        let geometry = register_triangle_geometry(&mut app, local);
        let mut canvas = Canvas::new(local);
        canvas.push_path(Path {
            bounds: local,
            geometry,
            fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
        });
        let place = LogicalRect::new(px(300.0), px(200.0), px(20.0), px(10.0));
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::canvas(canvas)
                .layout_override(place)
                .build(tree, root)
                .expect("路径画布");
        }
        let before_add = pixels.readback().expect("读回");
        let added = drain(&mut app);
        assert!(!added.damage_full, "新增路径画布不得整帧");
        assert!(
            damage_covers(&added.damage, device_rect(&app, place)),
            "新增路径画布的 damage 必须覆盖其位置：{:?}",
            added.damage
        );
        let frame = replay(&app, &mut pixels);
        assert_incremental(&frame);
        assert_changes_within_damage(&before_add, &frame);
        assert_matches_baseline(&frame, &app, &[]);
        assert_eq!(
            pixel_at(
                pixels_of(&frame),
                (
                    (place.origin.x + px(5.0)).value() as u32,
                    (place.origin.y + px(2.0)).value() as u32
                )
            ),
            RED,
            "局部 damage 帧内画布中的 Path 必须真正绘制出来"
        );
    }

    fn canvas_with_quad(bounds: LogicalRect, quad: LogicalRect, fill: Color) -> Canvas {
        let mut canvas = Canvas::new(bounds);
        canvas.push_quad(crate::paint::primitive::Quad {
            bounds: quad,
            corner_radius: [px(0.0); 4],
            paint: crate::paint::primitive::QuadPaint::Solid { fill, border: None },
        });
        canvas
    }

    fn published_layers(app: &TestApp) -> Vec<crate::render::layer::LayerOp> {
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("窗口")
            .tree()
            .layers()
            .published()
            .iter()
            .cloned()
            .collect()
    }

    fn mount_canvas_child(
        app: &mut TestApp,
        parent: NodeId,
        canvas: Canvas,
        bounds: LogicalRect,
    ) -> NodeId {
        let window = app.window_id();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        NodeBuilder::canvas(canvas)
            .style(absolute_at(bounds))
            .build(tree, parent)
            .expect("canvas 子节点")
    }

    fn opaque_group(app: &mut TestApp, bounds: LogicalRect, opacity: f32) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(bounds))
            .paint(PaintSpec::default())
            .build(tree, root)
            .expect("组");
        assert!(tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(opacity),
                ..StylePatch::default()
            }
        ));
        group
    }

    fn mount_alpha_scroll_canvas(
        app: &mut TestApp,
        with_group: bool,
        offset: f32,
    ) -> (NodeId, crate::interaction::ScrollHandle) {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let parent = if with_group {
            opaque_group(
                app,
                LogicalRect::new(px(0.0), px(0.0), px(300.0), px(300.0)),
                0.5,
            )
        } else {
            root
        };
        let viewport = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(50.0))
                        .top(px(20.0))
                        .size(px(100.0), px(100.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, parent)
                .expect("滚动容器")
        };
        let handle = app
            .app_mut()
            .make_scroll(
                window,
                viewport,
                crate::interaction::ScrollConfig::default(),
            )
            .expect("滚动容器登记");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(100.0), px(400.0)))
            .expect("内容尺寸");
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(offset)))
            .expect("预设滚动");
        let local = LogicalRect::new(px(0.0), px(0.0), px(100.0), px(40.0));
        let canvas = canvas_with_quad(local, local, Color::srgb(0.0, 0.0, 1.0, 1.0));
        let node = mount_canvas_child(
            app,
            viewport,
            canvas,
            LogicalRect::new(px(0.0), px(320.0), px(100.0), px(40.0)),
        );
        (node, handle)
    }

    fn count_visible_blue(app: &TestApp) -> usize {
        let pixels = baseline(app);
        let mut count = 0;
        for y in 40..80 {
            for x in 50..150 {
                let color = pixel(&pixels, x, y);
                if color[2] > 200 && color[0] < 200 && color[1] < 200 {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn an_alpha_group_scroll_canvas_entering_the_viewport_keeps_its_pixels() {
        let _guard = gpu_guard();
        let mut grouped = TestApp::new();
        backdrop(&mut grouped);
        let _ = mount_alpha_scroll_canvas(&mut grouped, true, 300.0);
        let _ = drain(&mut grouped);
        assert_eq!(
            published_layers(&grouped).len(),
            1,
            "α 祖先组必须成为离屏层"
        );
        assert!(
            scroll_slots(&grouped)
                .iter()
                .any(|slot| slot.offset.y.value() > 0.0),
            "canvas 必须绑定滚动槽位"
        );
        assert_eq!(
            count_visible_blue(&grouped),
            4000,
            "首帧预设滚动进入视口的 Canvas 内容必须出现在层目标内"
        );

        let mut moving = TestApp::new();
        backdrop(&mut moving);
        let (_, handle) = mount_alpha_scroll_canvas(&mut moving, true, 0.0);
        let _ = drain(&mut moving);
        assert_eq!(count_visible_blue(&moving), 0, "内容在滚动进入视口前不可见");
        moving
            .app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚入");
        let _ = drain(&mut moving);
        assert_eq!(
            count_visible_blue(&moving),
            4000,
            "内容滚入视口后必须完整绘制"
        );
        moving
            .app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(100.0)))
            .expect("滚出");
        let _ = drain(&mut moving);
        assert_eq!(count_visible_blue(&moving), 0, "内容滚出视口后必须完全裁掉");
        moving
            .app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("再滚入");
        let _ = drain(&mut moving);
        assert_eq!(count_visible_blue(&moving), 4000, "再次滚入后必须完整绘制");

        let mut normal = TestApp::new();
        backdrop(&mut normal);
        let _ = mount_alpha_scroll_canvas(&mut normal, false, 300.0);
        let _ = drain(&mut normal);
        assert!(published_layers(&normal).is_empty());
        assert_eq!(
            count_visible_blue(&normal),
            4000,
            "无祖先组的滚动 Canvas 必须完整可见"
        );
    }

    #[test]
    fn a_layer_group_with_canvas_content_matches_the_baked_alpha_within_one_lsb() {
        let _guard = gpu_guard();
        let mut layered = TestApp::new();
        backdrop(&mut layered);
        let group = opaque_group(
            &mut layered,
            LogicalRect::new(px(100.0), px(100.0), px(80.0), px(80.0)),
            0.5,
        );
        let local = LogicalRect::new(px(0.0), px(0.0), px(80.0), px(80.0));
        let canvas = canvas_with_quad(local, local, Color::srgb(1.0, 0.0, 0.0, 1.0));
        let canvas_node = mount_canvas_child(&mut layered, group, canvas, local);
        let _ = drain(&mut layered);
        let layers = published_layers(&layered);
        assert_eq!(layers.len(), 1, "含 Canvas 的 α 组必须真的走离屏层");
        let chunk = layered
            .app()
            .window(layered.window_id())
            .expect("窗口")
            .tree()
            .chunk_of(canvas_node)
            .expect("canvas chunk");
        assert!(
            layers[0].content.iter().any(|entry| entry.chunk == chunk),
            "层内容必须包含 Canvas chunk"
        );
        let layered_pixels = baseline(&layered);

        let mut baked = TestApp::new();
        backdrop(&mut baked);
        let root = baked
            .app()
            .window(baked.window_id())
            .expect("窗口")
            .tree()
            .root();
        let _ = mount_canvas_child(
            &mut baked,
            root,
            canvas_with_quad(local, local, Color::srgb(1.0, 0.0, 0.0, 0.5)),
            LogicalRect::new(px(100.0), px(100.0), px(80.0), px(80.0)),
        );
        let _ = drain(&mut baked);
        assert!(
            published_layers(&baked).is_empty(),
            "逐图元 α 参考场景不得产层（否则不是回退对照）"
        );
        let baked_pixels = baseline(&baked);
        let diff = compare_pixels(&baked_pixels, &layered_pixels, &[]);
        assert!(
            diff.span <= 1,
            "含 Canvas 的层组 α 与烘焙逐图元 α 必须 ≤1 LSB：span={} at {:?}",
            diff.span,
            diff.at
        );
        let point = (140u32, 140u32);
        assert_eq!(
            pixel_at(&layered_pixels, point),
            pixel_at(&baked_pixels, point),
            "全覆盖区域必须逐字节一致"
        );
    }

    #[test]
    fn a_canvas_layer_group_survives_force_full_and_resize() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let group = opaque_group(
            &mut app,
            LogicalRect::new(px(100.0), px(100.0), px(80.0), px(80.0)),
            0.5,
        );
        let local = LogicalRect::new(px(0.0), px(0.0), px(80.0), px(80.0));
        let canvas = canvas_with_quad(local, local, Color::srgb(1.0, 0.0, 0.0, 1.0));
        let _ = mount_canvas_child(&mut app, group, canvas, local);
        let _ = drain(&mut app);
        assert_eq!(published_layers(&app).len(), 1, "首帧必须建离屏层");
        let first = baseline(&app);
        {
            let window = app.window_id();
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            tree.force_full_paint();
            tree.mark_paint(root);
        }
        let full = drain(&mut app);
        assert!(full.rendered, "强制全量帧必须真正提交");
        assert!(full.damage_full, "force_full 必须触发全量 damage");
        assert_eq!(
            published_layers(&app).len(),
            1,
            "第二次全量帧复用 chunk 后不得丢失 Layer 通道"
        );
        let second = baseline(&app);
        let diff = compare_pixels(&first, &second, &[]);
        assert!(diff.span <= 2, "两次全量帧像素必须一致：{diff:?}");
        {
            let window = app.window_id();
            app.app_mut()
                .window_mut(window)
                .expect("window")
                .set_size(crate::math::LogicalSize::new(px(360.0), px(300.0)));
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let resized = drain(&mut app);
        assert!(
            resized.rendered && resized.damage_full,
            "resize 必须触发全量帧"
        );
        assert_eq!(
            published_layers(&app).len(),
            1,
            "resize 全量帧后 Canvas 组仍必须走 Layer 通道"
        );
    }

    #[test]
    fn a_layer_group_with_geometry_content_matches_the_baked_alpha_within_one_lsb() {
        let _guard = gpu_guard();
        let local = LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0));
        let mut layered = TestApp::new();
        backdrop(&mut layered);
        let group = opaque_group(
            &mut layered,
            LogicalRect::new(px(120.0), px(120.0), px(80.0), px(80.0)),
            0.5,
        );
        let geometry = register_triangle_geometry(&mut layered, local);
        let geometry_node = {
            let window = layered.window_id();
            let tree = layered
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut();
            NodeBuilder::geometry(geometry)
                .style(absolute_at(local))
                .build(tree, group)
                .expect("几何子节点")
        };
        let _ = drain(&mut layered);
        let layers = published_layers(&layered);
        assert_eq!(layers.len(), 1, "含 Geometry 的 α 组必须真的走离屏层");
        let chunk = layered
            .app()
            .window(layered.window_id())
            .expect("窗口")
            .tree()
            .chunk_of(geometry_node)
            .expect("几何 chunk");
        assert!(
            layers[0].content.iter().any(|entry| entry.chunk == chunk),
            "层内容必须包含 Geometry chunk"
        );
        let layered_pixels = baseline(&layered);

        let mut baked = TestApp::new();
        backdrop(&mut baked);
        let root = baked
            .app()
            .window(baked.window_id())
            .expect("窗口")
            .tree()
            .root();
        {
            let baked_geometry = register_triangle_geometry(&mut baked, local);
            let window = baked.window_id();
            let tree = baked.app_mut().window_mut(window).expect("窗口").tree_mut();
            let node = NodeBuilder::geometry(baked_geometry)
                .style(absolute_at(LogicalRect::new(
                    px(120.0),
                    px(120.0),
                    px(40.0),
                    px(40.0),
                )))
                .build(tree, root)
                .expect("烘焙几何节点");
            assert!(tree.set_style_patch_for_test(
                node,
                StylePatch {
                    foreground: Some(Color::WHITE.with_opacity(0.5)),
                    ..StylePatch::default()
                }
            ));
        }
        let _ = drain(&mut baked);
        assert!(
            published_layers(&baked).is_empty(),
            "逐图元 α 参考场景不得产层（否则不是回退对照）"
        );
        let baked_pixels = baseline(&baked);
        let diff = compare_pixels(&baked_pixels, &layered_pixels, &[]);
        assert!(
            diff.span <= 1,
            "含 Geometry 的层组 α 与烘焙逐图元 α 必须 ≤1 LSB：span={} at {:?}",
            diff.span,
            diff.at
        );
    }

    #[test]
    fn an_incremental_container_scale_frame_damages_the_old_and_new_composite_bounds() {
        use crate::interaction::{AnimationSpec, AnimationTarget, Easing};

        let _guard = gpu_guard();
        let mut app = TestApp::new();
        let group = scaled_container(&mut app);
        let window = app.window_id();
        let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
        let animate = |app: &mut TestApp, scale: f32| {
            app.app_mut()
                .animate(
                    window,
                    group,
                    AnimationTarget::scale(scale),
                    AnimationSpec::Tween {
                        duration: Duration::ZERO,
                        easing: Easing::Linear,
                    },
                )
                .expect("scale 动画");
        };
        animate(&mut app, 0.75);
        let first = drain(&mut app);
        let first_frame = replay_record(&app, &mut pixels, &first);
        assert!(
            !matches!(first_frame, PixelFrame::Idle),
            "首帧必须渲染（rendered={}）",
            first.rendered
        );
        animate(&mut app, 0.5);
        let incremental = drain(&mut app);
        assert!(
            !incremental.damage_full,
            "只改合成调色板的 scale 帧必须是增量帧"
        );
        let frame = replay_record(&app, &mut pixels, &incremental);
        assert!(
            matches!(frame, PixelFrame::Incremental { .. }),
            "持久目标必须把调色板 scale 帧当增量帧处理"
        );
        let incremental_pixels = pixels_of(&frame).clone();
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = app.app_mut().frame(window).expect("窗口");
        let reemitted = app.frame_record().clone();
        let reference = replay_record(&app, &mut pixels, &reemitted);
        let reference_pixels = pixels_of(&reference).clone();
        let diff = compare_pixels(&reference_pixels, &incremental_pixels, &[]);
        assert_eq!(
            diff.span, 0,
            "增量 scale 帧的 damage 必须覆盖旧∪新合成设备包围盒：span={} at {:?}",
            diff.span, diff.at
        );
    }

    fn blue_fill() -> PaintSpec {
        PaintSpec {
            background: Color::srgb(0.0, 0.0, 1.0, 1.0),
            ..PaintSpec::default()
        }
    }

    fn green_fill() -> PaintSpec {
        PaintSpec {
            background: Color::srgb(0.0, 1.0, 0.0, 1.0),
            ..PaintSpec::default()
        }
    }

    fn red_fill() -> PaintSpec {
        PaintSpec {
            background: Color::srgb(1.0, 0.0, 0.0, 1.0),
            ..PaintSpec::default()
        }
    }

    fn container_at(app: &mut TestApp, origin: LogicalPoint) -> NodeId {
        let bounds = LogicalRect::new(origin.x, origin.y, px(80.0), px(80.0));
        let red = LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0));
        let green = LogicalRect::new(px(20.0), px(20.0), px(40.0), px(40.0));
        backdrop(app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(bounds))
            .paint(blue_fill())
            .build(tree, root)
            .expect("组");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(red))
            .paint(red_fill())
            .build(tree, group)
            .expect("红块");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(green))
            .paint(green_fill())
            .build(tree, group)
            .expect("绿块");
        group
    }

    fn scaled_container(app: &mut TestApp) -> NodeId {
        container_at(app, LogicalPoint::new(px(100.0), px(100.0)))
    }

    fn settle_translate(app: &mut TestApp, node: NodeId, offset: LogicalPoint) {
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(offset),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("translate 动画");
    }

    fn composite_translate(app: &TestApp, layer: &crate::render::layer::LayerOp) -> [f32; 2] {
        app.app()
            .window(app.window_id())
            .expect("窗口")
            .tree()
            .chains()
            .palettes()
            .composite_translate(layer.transform)
    }

    fn interior_span(
        reference: &SnapshotImage,
        actual: &SnapshotImage,
        edges: &[u32],
    ) -> (u8, u32) {
        let mut span = 0u8;
        let mut compared = 0u32;
        for y in 0..reference.height {
            for x in 0..reference.width {
                if edges
                    .iter()
                    .any(|edge| x.abs_diff(*edge) <= 2 || y.abs_diff(*edge) <= 2)
                {
                    continue;
                }
                compared += 1;
                let left = pixel_at(reference, (x, y));
                let right = pixel_at(actual, (x, y));
                for channel in 0..4 {
                    span = span.max(left[channel].abs_diff(right[channel]));
                }
            }
        }
        (span, compared)
    }

    #[test]
    fn a_container_scale_animation_composites_the_whole_group() {
        use crate::{
            interaction::{AnimationSpec, AnimationTarget, Easing},
            node::tree::PopupTransform,
        };

        let _guard = gpu_guard();
        let scale = 0.75;
        let mut composite = TestApp::new();
        let group = scaled_container(&mut composite);
        let window = composite.window_id();
        composite
            .app_mut()
            .animate(
                window,
                group,
                AnimationTarget::scale(scale),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("scale 动画");
        let _ = drain(&mut composite);
        let layers = published_layers(&composite);
        assert_eq!(layers.len(), 1, "有子节点的 scale 动画必须走离屏层合成");
        assert!(
            !layers[0].transform.is_none(),
            "合成缩放必须接 TransformPalette 槽位"
        );
        assert_eq!(
            composite
                .app()
                .window(window)
                .expect("窗口")
                .tree()
                .chains()
                .palettes()
                .transform_scale(layers[0].transform),
            Vec2::splat(scale),
            "调色板 sx/sy 必须等于动画缩放"
        );
        let pixels_composite = baseline(&composite);

        let tree = composite
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut();
        tree.force_full_paint();
        let _ = drain(&mut composite);
        let pixels_reemitted = baseline(&composite);
        assert_eq!(
            compare_pixels(&pixels_reemitted, &pixels_composite, &[]).span,
            0,
            "同一 scale 的权威重发射必须与中段合成帧逐字节一致"
        );

        let mut baked = TestApp::new();
        let baked_group = scaled_container(&mut baked);
        let window = baked.window_id();
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_scale_baking(true);
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_transform(
                baked_group,
                Some(PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 1.0,
                    scale,
                    pivot: LogicalPoint::new(px(100.0), px(100.0)),
                    blocked: false,
                }),
            );
        let _ = drain(&mut baked);
        assert!(
            published_layers(&baked).is_empty(),
            "逐图元烘焙 scale 的参考场景不得产层"
        );
        let pixels_baked = baseline(&baked);

        let edges = [100u32, 115, 130, 145, 160];
        let (span, compared) = interior_span(&pixels_baked, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert!(
            span <= 1,
            "组 scale 合成与权威重发射在全覆盖区必须 ≤1 LSB：span={span}"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (110, 110)),
            pixel_at(&pixels_baked, (110, 110)),
            "红块内部必须逐字节一致"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (140, 140)),
            pixel_at(&pixels_baked, (140, 140)),
            "绿块（子节点）内部必须逐字节一致"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (150, 150)),
            pixel_at(&pixels_baked, (150, 150)),
            "被缩小的组背景必须与烘焙一致"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (118, 118)),
            [0, 255, 0, 255],
            "子节点必须随组一起缩放（缩放后该点落到绿块）"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (170, 170)),
            WHITE,
            "缩放后组外区域必须回到背景（内容真的收窄了）"
        );

        let mut unscaled = TestApp::new();
        let _ = scaled_container(&mut unscaled);
        let _ = drain(&mut unscaled);
        let pixels_unscaled = baseline(&unscaled);
        assert_eq!(
            pixel_at(&pixels_unscaled, (118, 118)),
            [255, 0, 0, 255],
            "未缩放场景在该点仍是红块"
        );
        assert_eq!(
            pixel_at(&pixels_unscaled, (170, 170)),
            BLUE,
            "未缩放场景在该点仍是组背景"
        );
        assert_ne!(
            pixel_at(&pixels_unscaled, (170, 170)),
            pixel_at(&pixels_composite, (170, 170)),
            "合成缩放必须真的缩小内容"
        );
    }

    #[test]
    fn a_non_uniform_container_scale_composites_against_the_scaled_layout_authority() {
        let _guard = gpu_guard();
        let scale = Vec2::new(0.5, 1.5);
        let mut composite = TestApp::new();
        let group = scaled_container(&mut composite);
        let window = composite.window_id();
        composite
            .app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Scale(scale),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("非均匀 scale 动画");
        let _ = drain(&mut composite);
        let layers = published_layers(&composite);
        assert_eq!(layers.len(), 1, "非均匀 scale 必须走离屏层合成");
        assert!(!layers[0].transform.is_none(), "层变换必须接调色板槽位");
        let palettes = composite
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .chains()
            .palettes();
        assert_eq!(
            palettes.transform_scale(layers[0].transform),
            scale,
            "层调色板必须逐轴携带 sx/sy"
        );
        let dpr = composite
            .app()
            .window(window)
            .expect("窗口")
            .device_pixel_ratio();
        let group_bounds = composite
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .get(group)
            .expect("group")
            .layout()
            .bounds;
        let target = crate::render::layer::LayerTarget::bucket(group_bounds, dpr);
        assert_eq!(
            layers[0].target, target,
            "层 target 桶由 1:1 内容包围盒决定（与缩放无关）"
        );
        assert_eq!(
            layers[0].target.physical_size(),
            target.physical_size(),
            "层 target 分辨率是内容 1:1 分辨率（不是缩放后尺寸）"
        );
        let pixels_composite = baseline(&composite);

        {
            let tree = composite
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = drain(&mut composite);
        let pixels_reemitted = baseline(&composite);
        assert_eq!(
            compare_pixels(&pixels_reemitted, &pixels_composite, &[]).span,
            0,
            "同一非均匀 scale 的权威重发射必须与合成帧逐字节一致"
        );

        composite
            .app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Scale(Vec2::new(0.75, 0.5)),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("换一个非均匀 scale");
        let _ = drain(&mut composite);
        assert_eq!(
            published_layers(&composite)[0].target,
            target,
            "非均匀 scale 变化不得更换 target（分辨率与 scale 无关）"
        );

        let mut laid_out = TestApp::new();
        let authority_group = scaled_layout_authority(&mut laid_out);
        let _ = drain(&mut laid_out);
        assert!(
            published_layers(&laid_out).is_empty(),
            "按非均匀缩放重排布局的权威场景不得产层"
        );
        let pixels_laid_out = baseline(&laid_out);
        let authority_window = laid_out.window_id();
        assert!(
            laid_out
                .app()
                .window(authority_window)
                .expect("窗口")
                .tree()
                .get(authority_group)
                .is_ok(),
            "权威场景必须真的挂了组"
        );

        let edges = [100u32, 110, 120, 130, 140, 160, 190, 220];
        let (span, compared) = interior_span(&pixels_laid_out, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert_eq!(
            span, 0,
            "非均匀层合成与按缩放重排布局的权威帧在全覆盖区必须逐字节一致：span={span}"
        );
        for point in [(105u32, 120u32), (120, 160), (135, 120), (135, 200)] {
            assert_eq!(
                pixel_at(&pixels_composite, point),
                pixel_at(&pixels_laid_out, point),
                "全覆盖像素必须逐字节一致：{point:?}"
            );
        }
        assert_eq!(
            pixel_at(&pixels_composite, (105, 120)),
            RED,
            "红色子块必须随组按 0.5×1.5 缩放"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (120, 160)),
            [0, 255, 0, 255],
            "绿色子块必须落到逐轴缩放后的位置"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (135, 200)),
            BLUE,
            "组背景必须沿 y 轴拉伸到 220"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (160, 120)),
            WHITE,
            "组背景沿 x 轴收窄后，旧布局区域必须回到背景"
        );
    }

    fn scaled_layout_authority(app: &mut TestApp) -> NodeId {
        backdrop(app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(100.0),
                px(100.0),
                px(40.0),
                px(120.0),
            )))
            .paint(blue_fill())
            .build(tree, root)
            .expect("组");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(0.0),
                px(0.0),
                px(20.0),
                px(60.0),
            )))
            .paint(red_fill())
            .build(tree, group)
            .expect("红块");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(10.0),
                px(30.0),
                px(20.0),
                px(60.0),
            )))
            .paint(green_fill())
            .build(tree, group)
            .expect("绿块");
        group
    }

    #[test]
    fn a_rotated_childless_box_renders_about_its_center_on_the_gpu() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let _backdrop = backdrop(&mut app);
        let bounds = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0));
        let node = mount(&mut app, root, bounds, blue());
        let _ = drain(&mut app);
        let before = baseline(&app);
        assert_eq!(
            pixel_at(&before, (140, 105)),
            BLUE,
            "前置：旋转前盒内中心上方必须是蓝色"
        );
        assert_eq!(
            pixel_at(&before, (140, 85)),
            WHITE,
            "前置：旋转前盒上方必须是背景"
        );

        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("旋转动画");
        let _ = drain(&mut app);
        let after = baseline(&app);
        assert_eq!(
            pixel_at(&after, (140, 85)),
            BLUE,
            "90° 旋转后的盒必须覆盖原盒上方的扫掠区域（绕节点中心）"
        );
        assert_eq!(
            pixel_at(&after, (140, 155)),
            BLUE,
            "90° 旋转后的盒必须覆盖原盒下方的扫掠区域"
        );
        assert_eq!(
            pixel_at(&after, (105, 120)),
            WHITE,
            "90° 旋转后原盒左端必须让出（绕中心而不是绕原点）"
        );
        assert_eq!(
            pixel_at(&after, (175, 120)),
            WHITE,
            "90° 旋转后原盒右端必须让出"
        );
        assert_eq!(pixel_at(&after, (140, 120)), BLUE, "旋转中心必须仍被盒覆盖");
    }

    #[test]
    fn a_rotated_canvas_renders_about_its_center_on_the_gpu() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let _backdrop = backdrop(&mut app);
        let bounds = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0));
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(40.0)));
        canvas.push_quad(crate::paint::primitive::Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(80.0), px(40.0)),
            corner_radius: [px(0.0); 4],
            paint: crate::paint::primitive::QuadPaint::Solid {
                fill: Color::srgb(0.0, 0.0, 1.0, 1.0),
                border: None,
            },
        });
        let node = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::canvas(canvas)
                .layout_override(bounds)
                .build(tree, root)
                .expect("Canvas 节点")
        };
        let _ = drain(&mut app);
        assert_eq!(
            pixel_at(&baseline(&app), (140, 105)),
            BLUE,
            "前置：旋转前画布内容在节点盒内"
        );

        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("旋转动画");
        let _ = drain(&mut app);
        let after = baseline(&app);
        assert_eq!(
            pixel_at(&after, (140, 85)),
            BLUE,
            "画布 chunk 外提平移后必须能作为整体绕节点中心旋转"
        );
        assert_eq!(
            pixel_at(&after, (105, 120)),
            WHITE,
            "旋转后画布原左端必须让出"
        );
    }

    #[test]
    fn a_rotated_box_under_a_clip_renders_like_the_palette_path_on_the_gpu() {
        let _guard = gpu_guard();
        let mut palette = TestApp::new();
        let palette_window = palette.window_id();
        let palette_root = palette
            .app()
            .window(palette_window)
            .expect("窗口")
            .tree()
            .root();
        let _palette_backdrop = backdrop(&mut palette);
        let bounds = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0));
        let palette_node = mount(&mut palette, palette_root, bounds, blue());
        let _ = drain(&mut palette);
        palette
            .app_mut()
            .animate(
                palette_window,
                palette_node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("palette 旋转");
        let _ = drain(&mut palette);
        {
            let tree = palette.app().window(palette_window).expect("窗口").tree();
            assert!(
                tree.chunk_origin(palette_node).is_some(),
                "前置：无裁剪的叶子必须走 palette 外部化路径"
            );
        }
        let palette_pixels = baseline(&palette);

        let mut baked = TestApp::new();
        let baked_window = baked.window_id();
        let baked_root = baked
            .app()
            .window(baked_window)
            .expect("窗口")
            .tree()
            .root();
        let _baked_backdrop = backdrop(&mut baked);
        let baked_node = {
            let tree = baked
                .app_mut()
                .window_mut(baked_window)
                .expect("窗口")
                .tree_mut();
            let clip = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(60.0))
                        .top(px(60.0))
                        .size(px(160.0), px(160.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, baked_root)
                .expect("裁剪容器");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(40.0), px(40.0), px(80.0), px(40.0)))
                .paint(blue())
                .build(tree, clip)
                .expect("裁剪内叶子")
        };
        let _ = drain(&mut baked);
        baked
            .app_mut()
            .animate(
                baked_window,
                baked_node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("烘焙旋转");
        let _ = drain(&mut baked);
        {
            let tree = baked.app().window(baked_window).expect("窗口").tree();
            assert!(
                tree.chunk_origin(baked_node).is_none(),
                "前置：裁剪子树里的叶子必须走烘焙路径"
            );
            let chunk = tree.chunk_of(baked_node).expect("chunk");
            let index = tree.chunks.chunk_translate(chunk);
            assert_ne!(
                index,
                crate::paint::scene::CHUNK_TRANSLATE_NONE,
                "烘焙路径必须挂上旋转变换槽位"
            );
            assert_eq!(
                tree.chains().palettes().slot_transform(index + 1),
                [0.0, 0.0, 1.0, 1.0],
                "烘焙旋转槽位必须是纯旋转"
            );
        }
        let baked_pixels = baseline(&baked);
        let span = region_diff(&palette_pixels, &baked_pixels, 124, 84, 156, 156);
        assert_eq!(span, 0, "palette 与烘焙路径必须逐字节一致：span={span}");
        for point in [(140u32, 85u32), (140, 120), (140, 155)] {
            assert_eq!(
                pixel_at(&palette_pixels, point),
                BLUE,
                "palette 路径旋转后的盒必须覆盖 {point:?}"
            );
            assert_eq!(
                pixel_at(&baked_pixels, point),
                pixel_at(&palette_pixels, point),
                "烘焙路径在 {point:?} 必须与 palette 路径一致"
            );
        }
        for point in [(105u32, 120u32), (175, 120)] {
            assert_eq!(
                pixel_at(&baked_pixels, point),
                pixel_at(&palette_pixels, point),
                "旋转后原盒左右端在 {point:?} 必须让出且两条路径一致"
            );
            assert_eq!(pixel_at(&baked_pixels, point), WHITE);
        }
    }

    #[test]
    fn a_rotated_box_under_a_scrolled_viewport_turns_about_its_screen_center() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let (viewport, handle) = mount_scrolled_viewport(&mut app);
        let row = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let clip = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(20.0))
                        .top(px(320.0))
                        .size(px(240.0), px(120.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, viewport)
                .expect("滚动内容里的裁剪容器");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
                .paint(blue())
                .build(tree, clip)
                .expect("滚动行")
        };
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚动");
        let _ = drain(&mut app);
        assert_eq!(
            pixel_at(&baseline(&app), (180, 140)),
            BLUE,
            "前置：滚动 offset=300 时行中心在屏幕 (180,140)"
        );
        app.app_mut()
            .animate(
                window,
                row,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("滚动子树旋转");
        let record = drain(&mut app);
        {
            let tree = app.app().window(window).expect("窗口").tree();
            assert!(
                tree.chunk_origin(row).is_none(),
                "前置：滚动子树里的裁剪叶子必须走烘焙路径"
            );
            let chunk = tree.chunk_of(row).expect("chunk");
            let index = tree.chunks.chunk_translate(chunk);
            assert_ne!(
                index,
                crate::paint::scene::CHUNK_TRANSLATE_NONE,
                "滚动父级下的旋转必须烘焙到变换槽位"
            );
            assert_eq!(
                tree.chains().rotation_at(index).expect("烘焙旋转").pivot,
                LogicalPoint::new(px(180.0), px(440.0)),
                "烘焙枢轴必须是滚动内容坐标里的节点中心"
            );
        }
        let swept = crate::math::DeviceRect::new(dp(135), dp(100), dp(225), dp(185));
        assert!(
            damage_covers(&record.damage, swept),
            "damage 必须覆盖滚动+裁剪后的扫掠 AABB {swept:?}（实际 {:?}）",
            record.damage
        );
        let pixels = baseline(&app);
        assert_eq!(
            pixel_at(&pixels, (180, 105)),
            BLUE,
            "90° 旋转后的行必须覆盖原位置上方（绕屏幕中心）"
        );
        assert_eq!(
            pixel_at(&pixels, (180, 175)),
            BLUE,
            "90° 旋转后的行必须覆盖原位置下方"
        );
        assert_eq!(
            pixel_at(&pixels, (150, 140)),
            WHITE,
            "旋转后原行左端必须让出"
        );
        assert_eq!(
            pixel_at(&pixels, (210, 140)),
            WHITE,
            "旋转后原行右端必须让出"
        );
        assert_eq!(pixel_at(&pixels, (180, 140)), BLUE, "旋转中心必须仍被覆盖");
    }

    #[test]
    fn a_container_translate_animation_composites_the_whole_group() {
        let _guard = gpu_guard();
        let mut composite = TestApp::new();
        let group = container_at(&mut composite, LogicalPoint::new(px(100.0), px(100.0)));
        let window = composite.window_id();
        composite
            .app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Translate(LogicalPoint::new(px(100.0), px(0.0))),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(100),
                    easing: Easing::Linear,
                },
            )
            .expect("translate 动画");
        let _ = drain(&mut composite);
        composite.advance(Duration::from_millis(40));
        let _ = drain(&mut composite);
        let layers = published_layers(&composite);
        assert_eq!(layers.len(), 1, "有子节点的 translate 必须走离屏层合成");
        assert!(
            !layers[0].transform.is_none(),
            "组平移必须接 TransformPalette 槽位"
        );
        let translate = composite_translate(&composite, &layers[0]);
        assert!(
            translate[0] > 0.0 && translate[0] < 100.0,
            "A/B 必须取中段平移（实际 {translate:?}）"
        );
        assert_eq!(translate[1], 0.0, "纵向没有平移");
        let offset = LogicalPoint::new(px(translate[0]), px(translate[1]));
        assert_eq!(
            popup_scale(&layers[0], &composite),
            1.0,
            "纯平移不得引入合成缩放"
        );
        let pixels_composite = baseline(&composite);
        assert_eq!(
            pixel_at(&pixels_composite, (110, 110)),
            WHITE,
            "平移后组原位置必须回到背景"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (150, 110)),
            RED,
            "子节点必须随组一起平移"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (170, 130)),
            [0, 255, 0, 255],
            "绿块必须落到平移后的位置"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (150, 150)),
            BLUE,
            "组背景必须落到平移后的位置"
        );

        let mut laid_out = TestApp::new();
        let _ = container_at(
            &mut laid_out,
            LogicalPoint::new(px(100.0) + offset.x, px(100.0) + offset.y),
        );
        let _ = drain(&mut laid_out);
        assert!(
            published_layers(&laid_out).is_empty(),
            "按平移布局的权威场景不得产层"
        );
        let pixels_laid_out = baseline(&laid_out);
        let edges = [
            100u32,
            140,
            160,
            180,
            220,
            240,
            (100.0 + offset.x.value()) as u32,
            (140.0 + offset.x.value()) as u32,
            (160.0 + offset.x.value()) as u32,
        ];
        let (span, compared) = interior_span(&pixels_laid_out, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert_eq!(
            span, 0,
            "组平移中段合成与按平移布局的权威帧在全覆盖区必须逐字节一致：span={span}"
        );
        let overall = compare_pixels(&pixels_laid_out, &pixels_composite, &[]);
        assert!(
            overall.span <= 1,
            "组平移只允许层 target 的 AA 边缘量化差（≤1 LSB）：span={} at {:?}",
            overall.span,
            overall.at
        );
        for point in [(150u32, 110u32), (170, 130), (150, 150), (215, 175)] {
            assert_eq!(
                pixel_at(&pixels_composite, point),
                pixel_at(&pixels_laid_out, point),
                "全覆盖像素必须逐字节一致：{point:?}"
            );
        }

        let mut later = TestApp::new();
        let later_group = container_at(&mut later, LogicalPoint::new(px(100.0), px(100.0)));
        settle_translate(
            &mut later,
            later_group,
            LogicalPoint::new(px(80.0), px(24.0)),
        );
        let _ = drain(&mut later);
        let later_layers = published_layers(&later);
        assert_eq!(later_layers.len(), 1);
        assert_eq!(
            later_layers[0].target, layers[0].target,
            "平移不得更换 target（位图分辨率与位移无关）"
        );
        assert_eq!(
            later_layers[0].target.physical_origin(),
            layers[0].target.physical_origin(),
            "平移不得移动 target 桶原点"
        );
    }

    #[test]
    fn an_incremental_container_translate_frame_damages_the_old_and_new_composite_bounds() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        let group = container_at(&mut app, LogicalPoint::new(px(100.0), px(100.0)));
        let window = app.window_id();
        let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
        settle_translate(&mut app, group, LogicalPoint::new(px(20.0), px(0.0)));
        let first = drain(&mut app);
        let first_frame = replay_record(&app, &mut pixels, &first);
        assert!(
            !matches!(first_frame, PixelFrame::Idle),
            "首帧必须渲染（rendered={}）",
            first.rendered
        );
        let layer = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layer_scale(group)
            .expect("层合成槽位");
        let old_box = layer.composite_box(Vec2::splat(1.0), LogicalPoint::new(px(20.0), px(0.0)));
        let new_box = layer.composite_box(Vec2::splat(1.0), LogicalPoint::new(px(40.0), px(0.0)));
        settle_translate(&mut app, group, LogicalPoint::new(px(40.0), px(0.0)));
        let incremental = drain(&mut app);
        assert!(
            !incremental.damage_full,
            "只改合成调色板平移的帧必须是增量帧"
        );
        assert_eq!(
            incremental.stats.painted_chunks, 0,
            "组平移必须零重发射（不得重建任何 chunk）"
        );
        assert!(
            damage_covers(&incremental.damage, device_rect(&app, old_box)),
            "damage 必须覆盖旧的合成包围盒"
        );
        assert!(
            damage_covers(&incremental.damage, device_rect(&app, new_box)),
            "damage 必须覆盖新的合成包围盒"
        );
        let frame = replay_record(&app, &mut pixels, &incremental);
        assert!(
            matches!(frame, PixelFrame::Incremental { .. }),
            "调色板平移帧必须走持久目标增量通路"
        );
        let incremental_pixels = pixels_of(&frame).clone();
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = app.app_mut().frame(window).expect("窗口");
        let reemitted = app.frame_record().clone();
        let reference = replay_record(&app, &mut pixels, &reemitted);
        assert_eq!(
            compare_pixels(pixels_of(&reference), &incremental_pixels, &[]).span,
            0,
            "增量平移帧的 damage 必须覆盖旧∪新合成包围盒"
        );
    }

    fn alpha_container(app: &mut TestApp, inner_relative: LogicalPoint) -> (NodeId, NodeId) {
        backdrop(app);
        let outer = opaque_group(
            app,
            LogicalRect::new(px(100.0), px(100.0), px(80.0), px(80.0)),
            0.5,
        );
        let window = app.window_id();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let inner = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                inner_relative.x,
                inner_relative.y,
                px(60.0),
                px(60.0),
            )))
            .paint(blue_fill())
            .build(tree, outer)
            .expect("内层组");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(0.0),
                px(0.0),
                px(40.0),
                px(40.0),
            )))
            .paint(red_fill())
            .build(tree, inner)
            .expect("红块");
        let _ = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(20.0),
                px(20.0),
                px(40.0),
                px(40.0),
            )))
            .paint(green_fill())
            .build(tree, inner)
            .expect("绿块");
        (outer, inner)
    }

    #[test]
    fn a_nested_translate_scale_and_alpha_composition_matches_the_baked_reference() {
        let _guard = gpu_guard();
        let mut composite = TestApp::new();
        let (_outer, inner) =
            alpha_container(&mut composite, LogicalPoint::new(px(10.0), px(10.0)));
        let window = composite.window_id();
        settle_translate(&mut composite, inner, LogicalPoint::new(px(12.0), px(0.0)));
        composite
            .app_mut()
            .animate(
                window,
                inner,
                AnimationTarget::scale(0.75),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("scale 动画");
        let _ = drain(&mut composite);
        let layers = published_layers(&composite);
        assert_eq!(
            layers.len(),
            1,
            "父级 α 必须并入内层 translate+scale 的合成层，不得再产一层"
        );
        let slot = composite
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layer_scale(inner)
            .expect("内层合成槽位");
        let inner_layer = layers
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .expect("内层合成层");
        assert_eq!(
            inner_layer.pivot,
            [110.0, 110.0],
            "缩放枢轴必须是内层布局原点"
        );
        assert_eq!(
            inner_layer.composite, 0.5,
            "父级 α 必须只乘进合成 α（不烘进内容）"
        );
        assert_eq!(
            popup_scale(inner_layer, &composite),
            0.75,
            "调色板 sx/sy 必须是动画缩放"
        );
        assert_eq!(
            composite_translate(&composite, inner_layer),
            [12.0, 0.0],
            "调色板 tx/ty 必须是动画平移"
        );
        let pixels_composite = baseline(&composite);

        let mut baked = TestApp::new();
        let (_baked_outer, baked_inner) =
            alpha_container(&mut baked, LogicalPoint::new(px(22.0), px(10.0)));
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_scale_baking(true);
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_transform(
                baked_inner,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 1.0,
                    scale: 0.75,
                    pivot: LogicalPoint::new(px(122.0), px(110.0)),
                    blocked: false,
                }),
            );
        let _ = drain(&mut baked);
        let baked_layers = published_layers(&baked);
        assert_eq!(baked_layers.len(), 1, "参考场景只允许父级 α 层");
        assert!(
            baked_layers[0].transform.is_none(),
            "参考场景不得占用合成缩放槽位（scale 必须逐图元烘焙）"
        );
        assert_eq!(baked_layers[0].composite, 0.5, "参考 α 只施加一次");
        let pixels_baked = baseline(&baked);
        assert_ne!(
            pixel_at(&pixels_baked, (135, 120)),
            WHITE,
            "烘焙参考必须真的画出了缩放后的红块"
        );

        let edges = [
            100u32, 110, 122, 125, 137, 140, 152, 155, 160, 167, 170, 180,
        ];
        let (span, compared) = interior_span(&pixels_baked, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert_eq!(
            span, 0,
            "嵌套 translate+scale+α 合成与逐图元烘焙参考在全覆盖区必须逐字节一致：span={span}"
        );
        for point in [(135u32, 120u32), (158, 148), (160, 115)] {
            assert_eq!(
                pixel_at(&pixels_composite, point),
                pixel_at(&pixels_baked, point),
                "嵌套合成的全覆盖像素必须逐字节一致：{point:?}"
            );
        }
        let composed = pixel_at(&pixels_composite, (135, 120));
        let expected = [255u8, 188, 188, 255];
        assert!(
            composed
                .iter()
                .zip(expected)
                .enumerate()
                .all(|(index, (actual, expected))| if index == 3 {
                    *actual == expected
                } else {
                    actual.abs_diff(expected) <= 1
                }),
            "外层 α=0.5 必须只施加一次（线性空间 50% 红 = sRGB 188；跨后端 AA/sRGB 量化容差 RGB≤1、alpha 精确；HEAD 基线在 lavapipe/macOS 同为 187）：{composed:?}"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (110, 110)),
            WHITE,
            "内层组原位置在平移后必须回到背景"
        );
    }

    #[test]
    fn a_popup_scale_and_an_animated_scale_compose_into_one_layer() {
        let _guard = gpu_guard();
        let popup_scale_factor = 0.9;
        let animated_scale_factor = 0.8;
        let mut composite = TestApp::new();
        backdrop(&mut composite);
        let (id, content, _panel) = panel_popup(&mut composite, crate::popup::PopupAnimation::None);
        let window = composite.window_id();
        let _ = drain(&mut composite);
        let center = popup_center(id, &composite);
        composite
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_transform(
                content,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 1.0,
                    scale: popup_scale_factor,
                    pivot: center,
                    blocked: false,
                }),
            );
        composite
            .app_mut()
            .animate(
                window,
                content,
                AnimationTarget::scale(animated_scale_factor),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("scale 动画");
        let _ = drain(&mut composite);
        let tree = composite.app().window(window).expect("窗口").tree();
        let origin = tree.get(content).expect("content").layout().bounds.origin;
        let slot = tree.layer_scale(content).expect("popup 合成槽位");
        let layers = published_layers(&composite);
        let layer = layers
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .expect("popup 合成层");
        let combined = popup_scale_factor * animated_scale_factor;
        let residual_x = center.x.value() * (1.0 - popup_scale_factor)
            + popup_scale_factor * origin.x.value() * (1.0 - animated_scale_factor);
        let residual_y = center.y.value() * (1.0 - popup_scale_factor)
            + popup_scale_factor * origin.y.value() * (1.0 - animated_scale_factor);
        let expected_pivot = [residual_x / (1.0 - combined), residual_y / (1.0 - combined)];
        assert_eq!(
            layer.pivot, expected_pivot,
            "两个枢轴必须按仿射复合（popup 在外、动画在内）合并成单一枢轴"
        );
        assert!(
            (popup_scale(layer, &composite) - combined).abs() < 1e-6,
            "调色板 sx/sy 必须是两个缩放的乘积"
        );
        assert_eq!(
            composite_translate(&composite, layer),
            [0.0, 0.0],
            "没有动画平移时 tx/ty 只含枢轴补偿"
        );
        let target = layer.target;
        let pixels_composite = baseline(&composite);

        let mut popup_only = TestApp::new();
        backdrop(&mut popup_only);
        let (popup_only_id, popup_only_content, _) =
            panel_popup(&mut popup_only, crate::popup::PopupAnimation::None);
        let _ = drain(&mut popup_only);
        let popup_only_center = popup_center(popup_only_id, &popup_only);
        popup_only
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_transform(
                popup_only_content,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 1.0,
                    scale: popup_scale_factor,
                    pivot: popup_only_center,
                    blocked: false,
                }),
            );
        let _ = drain(&mut popup_only);
        let popup_only_slot = popup_only
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layer_scale(popup_only_content)
            .expect("popup 合成槽位");
        let popup_only_layer = published_layers(&popup_only)
            .into_iter()
            .find(|layer| layer.transform == popup_only_slot.transform)
            .expect("popup 合成层");
        assert_eq!(
            popup_only_layer.target, target,
            "叠加动画缩放不得更换 target（分辨率与 scale 无关）"
        );
        assert_eq!(
            popup_only_layer.target.physical_size(),
            target.physical_size(),
            "叠加动画缩放不得改变 target 分辨率"
        );

        let mut baked = TestApp::new();
        backdrop(&mut baked);
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_scale_baking(true);
        let (baked_id, baked_content, _) =
            panel_popup(&mut baked, crate::popup::PopupAnimation::None);
        let _ = drain(&mut baked);
        let baked_center = popup_center(baked_id, &baked);
        assert_eq!(baked_center, center, "参考场景必须与合成场景同一弹层位置");
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_transform(
                baked_content,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 1.0,
                    scale: combined,
                    pivot: LogicalPoint::new(px(expected_pivot[0]), px(expected_pivot[1])),
                    blocked: false,
                }),
            );
        let _ = drain(&mut baked);
        assert!(
            published_layers(&baked).is_empty(),
            "逐图元烘焙参考不得产层"
        );
        let pixels_baked = baseline(&baked);

        let edges = [106u32, 120, 135, 149, 192, 128, 142, 157, 171, 186];
        let (span, compared) = interior_span(&pixels_baked, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert_eq!(
            span, 0,
            "popup 0.9 × animated 0.8 合成与权威烘焙在全覆盖区必须逐字节一致：span={span}"
        );
        let near_edge = |x: u32, y: u32| {
            edges
                .iter()
                .any(|edge| x.abs_diff(*edge) <= 2 || y.abs_diff(*edge) <= 2)
        };
        let mut outside: Vec<(u32, u32)> = Vec::new();
        for y in 0..pixels_baked.height {
            for x in 0..pixels_baked.width {
                if pixel_at(&pixels_composite, (x, y)) != pixel_at(&pixels_baked, (x, y))
                    && !near_edge(x, y)
                {
                    outside.push((x, y));
                }
            }
        }
        assert!(
            outside.is_empty(),
            "差异必须只出现在内容 AA 边缘（层 target 位图重采样），实际有 {} 个全覆盖像素不同：{:?}",
            outside.len(),
            &outside[..outside.len().min(8)]
        );
        for point in [(120u32, 140u32), (130, 150), (170, 170)] {
            assert_eq!(
                pixel_at(&pixels_composite, point),
                pixel_at(&pixels_baked, point),
                "popup×animated 合成的全覆盖像素必须逐字节一致：{point:?}"
            );
        }
        assert_ne!(
            pixel_at(&pixels_composite, (120, 140)),
            WHITE,
            "合成帧必须真的画出面板内容"
        );
    }

    fn fade_scale_spec() -> crate::popup::PopupSpec {
        let mut spec = crate::popup::PopupSpec::new(
            crate::popup::Anchor::WindowRect(LogicalRect::new(
                px(100.0),
                px(100.0),
                px(60.0),
                px(20.0),
            )),
            crate::popup::PlacementSpec::default(),
        );
        spec.animation = crate::popup::PopupAnimation::FadeScale;
        spec.focus = crate::popup::FocusPolicy::None;
        spec
    }

    fn popup_content_node(app: &TestApp, id: crate::popup::PopupId) -> NodeId {
        app.app()
            .popup_stack(app.window_id())
            .expect("stack")
            .entries
            .into_iter()
            .find(|entry| entry.id == id)
            .expect("popup entry")
            .node
    }

    fn popup_center(id: crate::popup::PopupId, app: &TestApp) -> LogicalPoint {
        let settled = app.app().popup_rect(id).expect("rect").hit;
        LogicalPoint::new(
            settled.origin.x + settled.size.width / 2.0,
            settled.origin.y + settled.size.height / 2.0,
        )
    }

    fn panel_popup(
        app: &mut TestApp,
        animation: crate::popup::PopupAnimation,
    ) -> (crate::popup::PopupId, NodeId, NodeId) {
        let window = app.window_id();
        let mut spec = fade_scale_spec();
        spec.animation = animation;
        let id = app
            .app_mut()
            .open_popup(
                window,
                spec,
                move |app, window, node| {
                    let tree = app.window_mut(window).expect("窗口").tree_mut();
                    let panel = NodeBuilder::boxed()
                        .style(StyleBuilder::new().size(px(120.0), px(80.0)).build())
                        .paint(white())
                        .build(tree, node)?;
                    NodeBuilder::boxed()
                        .style(absolute_at(LogicalRect::new(
                            px(0.0),
                            px(0.0),
                            px(40.0),
                            px(40.0),
                        )))
                        .paint(red_fill())
                        .build(tree, panel)?;
                    NodeBuilder::boxed()
                        .style(absolute_at(LogicalRect::new(
                            px(20.0),
                            px(20.0),
                            px(40.0),
                            px(40.0),
                        )))
                        .paint(green_fill())
                        .build(tree, panel)?;
                    Ok(())
                },
                None,
            )
            .expect("popup");
        let content = popup_content_node(app, id);
        let panel = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .child_at(content, 0)
            .expect("panel");
        (id, content, panel)
    }

    fn childless_popup(
        app: &mut TestApp,
        animation: crate::popup::PopupAnimation,
    ) -> (crate::popup::PopupId, NodeId) {
        let window = app.window_id();
        let mut spec = fade_scale_spec();
        spec.animation = animation;
        let id = app
            .app_mut()
            .open_popup(
                window,
                spec,
                move |app, window, node| {
                    let tree = app.window_mut(window).expect("窗口").tree_mut();
                    NodeBuilder::boxed()
                        .style(StyleBuilder::new().size(px(120.0), px(80.0)).build())
                        .paint(blue())
                        .build(tree, node)?;
                    Ok(())
                },
                None,
            )
            .expect("popup");
        let content = popup_content_node(app, id);
        let panel = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .child_at(content, 0)
            .expect("panel");
        (id, panel)
    }

    fn popup_scale(layer: &crate::render::layer::LayerOp, app: &TestApp) -> f32 {
        app.app()
            .window(app.window_id())
            .expect("窗口")
            .tree()
            .chains()
            .palettes()
            .transform_scale(layer.transform)
            .x
    }

    fn popup_layer_of(app: &TestApp, center: LogicalPoint) -> crate::render::layer::LayerOp {
        published_layers(app)
            .into_iter()
            .find(|layer| {
                (layer.pivot[0] - center.x.value()).abs() < 0.01
                    && (layer.pivot[1] - center.y.value()).abs() < 0.01
            })
            .expect("popup 合成层")
    }

    #[test]
    fn a_popup_fade_scale_mid_frame_composites_the_whole_panel() {
        let _guard = gpu_guard();
        let mut composite = TestApp::new();
        backdrop(&mut composite);
        let (id, _content, _panel) =
            panel_popup(&mut composite, crate::popup::PopupAnimation::FadeScale);
        let _ = drain(&mut composite);
        composite.advance(Duration::from_millis(30));
        let _ = drain(&mut composite);
        let center = popup_center(id, &composite);
        let scale = composite
            .app()
            .popup_stack(composite.window_id())
            .expect("stack")
            .entries
            .into_iter()
            .find(|entry| entry.id == id)
            .expect("entry")
            .paint_scale;
        assert!(
            (scale - 0.991_562_5).abs() < 1e-5,
            "30ms 处 popup scale 必须是 0.9915625：{scale}"
        );
        let layer = popup_layer_of(&composite, center);
        assert!(
            (popup_scale(&layer, &composite) - scale).abs() < 1e-6,
            "层合成槽位必须写入 popup scale"
        );
        assert_eq!(
            layer.target.physical_size(),
            [192, 192],
            "层 target 分辨率只由 64px 逻辑桶与 DPR 决定，与 scale 无关"
        );
        assert_eq!(layer.target.physical_origin(), [64, 64]);
        let pixels_composite = baseline(&composite);

        let mut baked = TestApp::new();
        backdrop(&mut baked);
        let window = baked.window_id();
        baked
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_popup_scale_baking(true);
        let (baked_id, _baked_content, _baked_panel) =
            panel_popup(&mut baked, crate::popup::PopupAnimation::FadeScale);
        let _ = drain(&mut baked);
        baked.advance(Duration::from_millis(30));
        let _ = drain(&mut baked);
        {
            let tree = baked.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = baked.app_mut().frame(window).expect("窗口");
        let _ = baked_id;
        let baked_scale = baked
            .app()
            .popup_stack(window)
            .expect("stack")
            .entries
            .into_iter()
            .find(|entry| entry.id == baked_id)
            .expect("entry")
            .paint_scale;
        assert_eq!(
            baked_scale.to_bits(),
            scale.to_bits(),
            "参考帧必须与合成帧处于同一动画时刻"
        );
        let baked_tree = baked.app().window(window).expect("窗口").tree();
        assert!(
            baked_tree.layers().published().iter().all(|layer| {
                baked_tree
                    .chains()
                    .palettes()
                    .transform_scale(layer.transform)
                    == Vec2::ONE
            }),
            "权威逐图元烘焙参考不得占用合成 scale 槽位"
        );
        let pixels_baked = baseline(&baked);

        let edges = [100u32, 120, 140, 160, 220, 124, 144, 164, 184, 204];
        let (span, compared) = interior_span(&pixels_baked, &pixels_composite, &edges);
        assert!(compared > 0, "必须真的比较了全覆盖像素");
        assert!(
            span <= 1,
            "FadeScale 中段帧合成 vs 权威逐图元烘焙必须 ≤1 LSB：span={span}"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (110, 130)),
            pixel_at(&pixels_baked, (110, 130)),
            "红块内部必须与烘焙参考逐字节一致"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (130, 150)),
            pixel_at(&pixels_baked, (130, 150)),
            "绿块内部必须与烘焙参考逐字节一致"
        );
        assert_eq!(
            pixel_at(&pixels_composite, (210, 194)),
            pixel_at(&pixels_baked, (210, 194)),
            "面板内部必须逐字节一致"
        );
        assert_ne!(
            pixel_at(&pixels_composite, (110, 130)),
            WHITE,
            "红块内部必须真的有内容"
        );
        assert_ne!(
            pixel_at(&pixels_composite, (130, 150)),
            WHITE,
            "绿块内部必须真的有内容"
        );

        let mut later = TestApp::new();
        backdrop(&mut later);
        let (later_id, _content, _panel) =
            panel_popup(&mut later, crate::popup::PopupAnimation::FadeScale);
        let _ = drain(&mut later);
        later.advance(Duration::from_millis(50));
        let _ = drain(&mut later);
        let later_layer = popup_layer_of(&later, popup_center(later_id, &later));
        assert_eq!(
            later_layer.target.physical_size(),
            layer.target.physical_size(),
            "改 scale 不得更换 target 分辨率"
        );
        assert_eq!(
            later_layer.target.physical_origin(),
            layer.target.physical_origin()
        );
    }

    #[test]
    fn an_incremental_popup_scale_frame_damages_the_old_and_new_composite_bounds() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let (id, content, _panel) = panel_popup(&mut app, crate::popup::PopupAnimation::None);
        let _ = drain(&mut app);
        let window = app.window_id();
        let center = popup_center(id, &app);
        let transform = |scale: f32, opacity: f32| {
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity,
                scale,
                pivot: center,
                blocked: false,
            })
        };
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.set_popup_transform(content, transform(0.9, 1.0));
        }
        let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
        let first = drain(&mut app);
        let frame = replay_record(&app, &mut pixels, &first);
        assert!(
            matches!(frame, PixelFrame::Full(_)),
            "首次合成帧必须整帧呈现（层首次建立）"
        );
        let bounds = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .layer_scale(content)
            .expect("层合成槽位")
            .bounds;
        let old_box = bounds.scaled_about(center, Vec2::splat(0.9));
        let new_box = bounds.scaled_about(center, Vec2::splat(0.8));
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.set_popup_transform(content, transform(0.8, 0.7));
        }
        let incremental = drain(&mut app);
        assert!(!incremental.damage_full, "调色板 scale/α 帧不得整帧重绘");
        assert!(
            damage_covers(&incremental.damage, device_rect(&app, old_box)),
            "damage 必须覆盖旧的合成包围盒"
        );
        assert!(
            damage_covers(&incremental.damage, device_rect(&app, new_box)),
            "damage 必须覆盖新的合成包围盒"
        );
        let frame = replay_record(&app, &mut pixels, &incremental);
        assert!(
            matches!(frame, PixelFrame::Incremental { .. }),
            "只改合成调色板的帧必须走持久目标增量通路"
        );
        let incremental_pixels = pixels_of(&frame).clone();
        let layer = popup_layer_of(&app, center);
        assert!(
            (popup_scale(&layer, &app) - 0.8).abs() < 1e-6,
            "增量帧必须把新 scale 写入层合成槽位"
        );
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = app.app_mut().frame(window).expect("窗口");
        let reemitted = app.frame_record().clone();
        let reference = replay_record(&app, &mut pixels, &reemitted);
        let reference_pixels = pixels_of(&reference).clone();
        assert_eq!(
            compare_pixels(&reference_pixels, &incremental_pixels, &[]).span,
            0,
            "增量 scale 帧 damage 必须覆盖旧∪新合成包围盒"
        );
    }

    #[test]
    fn the_first_visible_popup_frame_upgrades_the_layer_without_a_full_repaint() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let _ = drain(&mut app);
        let window = app.window_id();
        let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
        assert!(matches!(replay(&app, &mut pixels), PixelFrame::Full(_)));

        let (id, _content, _panel) = panel_popup(&mut app, crate::popup::PopupAnimation::FadeScale);
        app.advance(Duration::from_millis(6));
        let upgrade = drain(&mut app);
        assert!(upgrade.rendered, "首可见帧必须提交");
        assert!(!upgrade.damage_full, "首可见帧建层不得退化为整帧 damage");
        let full_frames = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .paint_counters()
            .full_frames;
        let layer = popup_layer_of(&app, popup_center(id, &app));
        let target = (layer.target.physical_origin(), layer.target.physical_size());
        assert!(
            !layer.content.is_empty(),
            "首可见帧合成层必须包含内容 chunk"
        );
        let frame = replay_record(&app, &mut pixels, &upgrade);
        assert!(
            matches!(frame, PixelFrame::Incremental { .. }),
            "首可见帧必须走持久目标的增量通路"
        );
        let upgrade_pixels = pixels_of(&frame).clone();
        assert_eq!(
            compare_pixels(&baseline(&app), &upgrade_pixels, &[]).span,
            0,
            "首可见帧像素必须与权威整帧逐字节一致"
        );
        assert_eq!(
            app.app()
                .window(window)
                .expect("窗口")
                .tree()
                .paint_counters()
                .full_frames,
            full_frames,
            "首可见帧不得整帧重绘"
        );

        app.advance(Duration::from_millis(24));
        let mid = drain(&mut app);
        assert!(!mid.damage_full, "后续调色板帧不得整帧 damage");
        let mid_layer = popup_layer_of(&app, popup_center(id, &app));
        assert_eq!(
            (
                mid_layer.target.physical_origin(),
                mid_layer.target.physical_size()
            ),
            target,
            "调色板-only 帧不得更换 target 桶"
        );
        let frame = replay_record(&app, &mut pixels, &mid);
        let mid_pixels = pixels_of(&frame).clone();
        assert_eq!(
            compare_pixels(&baseline(&app), &mid_pixels, &[]).span,
            0,
            "调色板-only 帧像素必须与权威整帧逐字节一致"
        );
        assert_eq!(
            app.app()
                .window(window)
                .expect("窗口")
                .tree()
                .paint_counters()
                .full_frames,
            full_frames,
            "后续调色板帧不得整帧重绘"
        );

        app.advance(Duration::from_millis(200));
        let _ = drain(&mut app);
        let settled_layer = popup_layer_of(&app, popup_center(id, &app));
        assert_eq!(
            (
                settled_layer.target.physical_origin(),
                settled_layer.target.physical_size()
            ),
            target,
            "收尾恒等层必须保留同一个 target 桶"
        );
        assert!(idle(&mut app), "动画收敛后 UI 必须回到零帧");
    }

    #[test]
    fn a_popup_scale_without_children_stays_on_the_baked_path() {
        let _guard = gpu_guard();
        let render = |bake: bool| {
            let mut app = TestApp::new();
            backdrop(&mut app);
            let window = app.window_id();
            if bake {
                app.app_mut()
                    .window_mut(window)
                    .expect("窗口")
                    .tree_mut()
                    .set_popup_scale_baking(true);
            }
            let (id, panel) = childless_popup(&mut app, crate::popup::PopupAnimation::None);
            let _ = drain(&mut app);
            let center = popup_center(id, &app);
            app.app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut()
                .set_popup_transform(
                    panel,
                    Some(crate::node::tree::PopupTransform {
                        offset: LogicalPoint::ZERO,
                        opacity: 0.7,
                        scale: 0.9,
                        pivot: center,
                        blocked: false,
                    }),
                );
            let _ = drain(&mut app);
            let tree = app.app().window(window).expect("窗口").tree();
            assert!(
                tree.layer_scale(panel).is_none(),
                "无子节点必须回退逐图元烘焙，不得占用层 scale 槽"
            );
            let scaled = LogicalRect::new(px(100.0), px(124.0), px(120.0), px(80.0))
                .scaled_about(center, Vec2::splat(0.9));
            let chunk = tree.chunk_of(panel).expect("panel chunk");
            let primitives = tree.chunks.chunk_primitives(chunk).expect("primitives");
            let crate::paint::primitive::Primitive::Quad(quad) = &primitives[0] else {
                panic!("面板必须是 Quad");
            };
            assert_eq!(quad.bounds, scaled, "回退路径必须逐图元烘焙 scale");
            baseline(&app)
        };
        let baked_off = render(false);
        let baked_on = render(true);
        assert_eq!(
            compare_pixels(&baked_off, &baked_on, &[]).span,
            0,
            "无子节点回退路径的像素必须与合成开关无关（现状一致）"
        );
        assert_ne!(
            pixel_at(&baked_off, (110, 130)),
            WHITE,
            "缩放后的面板内部必须仍有内容"
        );
        assert_eq!(
            pixel_at(&baked_off, (102, 126)),
            WHITE,
            "缩放后原左上角外必须回到背景"
        );
    }

    #[test]
    fn a_popup_scale_on_a_canvas_stays_consistent() {
        let _guard = gpu_guard();
        let render = |bake: bool| {
            let mut app = TestApp::new();
            backdrop(&mut app);
            let window = app.window_id();
            let root = app.app().window(window).expect("窗口").tree().root();
            if bake {
                app.app_mut()
                    .window_mut(window)
                    .expect("窗口")
                    .tree_mut()
                    .set_popup_scale_baking(true);
            }
            let local = LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0));
            let canvas = canvas_with_quad(
                local,
                LogicalRect::new(px(10.0), px(8.0), px(30.0), px(20.0)),
                Color::srgb(1.0, 0.0, 0.0, 1.0),
            );
            let node = mount_canvas_child(
                &mut app,
                root,
                canvas,
                LogicalRect::new(px(100.0), px(100.0), px(60.0), px(40.0)),
            );
            let _ = drain(&mut app);
            let center = LogicalPoint::new(px(130.0), px(120.0));
            app.app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut()
                .set_popup_transform(
                    node,
                    Some(crate::node::tree::PopupTransform {
                        offset: LogicalPoint::ZERO,
                        opacity: 1.0,
                        scale: 0.9,
                        pivot: center,
                        blocked: false,
                    }),
                );
            let _ = drain(&mut app);
            let tree = app.app().window(window).expect("窗口").tree();
            assert!(
                tree.layer_scale(node).is_none(),
                "Canvas 节点必须回退逐图元绘制"
            );
            assert!(published_layers(&app).is_empty(), "回退路径不得产层");
            baseline(&app)
        };
        let baked_off = render(false);
        let baked_on = render(true);
        assert_eq!(
            compare_pixels(&baked_off, &baked_on, &[]).span,
            0,
            "Canvas 回退路径的像素必须与合成开关无关（现状一致）"
        );
        assert_ne!(
            pixel_at(&baked_off, (130, 120)),
            WHITE,
            "缩放后的画布必须仍有红色内容"
        );
        assert_eq!(
            pixel_at(&baked_off, (101, 101)),
            WHITE,
            "缩放后画布外必须回到背景"
        );
    }

    #[test]
    fn a_settled_popup_layer_matches_a_direct_full_repaint() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let (id, _content, _panel) = panel_popup(&mut app, crate::popup::PopupAnimation::FadeScale);
        let _ = drain(&mut app);
        app.advance(Duration::from_millis(30));
        let _ = drain(&mut app);
        app.advance(Duration::from_millis(130));
        let _ = drain(&mut app);
        assert_eq!(
            app.app()
                .popup_stack(app.window_id())
                .expect("stack")
                .entries
                .into_iter()
                .find(|entry| entry.id == id)
                .expect("entry")
                .paint_scale,
            1.0,
            "动画结束后 popup scale 必须回到 1"
        );
        let center = popup_center(id, &app);
        let settled_layer = popup_layer_of(&app, center);
        assert!(
            (popup_scale(&settled_layer, &app) - 1.0).abs() < 1e-6,
            "结束后合成槽位必须是恒等缩放"
        );
        let pixels_settled = baseline(&app);

        let window = app.window_id();
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.force_full_paint();
            let root = tree.root();
            tree.mark_paint(root);
        }
        let _ = app.app_mut().frame(window).expect("窗口");
        assert_eq!(
            published_layers(&app).len(),
            0,
            "全量帧必须释放恒等合成槽位与层"
        );
        let pixels_direct = baseline(&app);
        let diff = compare_pixels(&pixels_settled, &pixels_direct, &[]);
        assert!(
            diff.span <= 1,
            "恒等合成层与直接绘制必须 ≤1 LSB：span={} at {:?}",
            diff.span,
            diff.at
        );
        for point in [(110u32, 130u32), (130, 150), (210, 194)] {
            assert_eq!(
                pixel_at(&pixels_settled, point),
                pixel_at(&pixels_direct, point),
                "稳定帧内部必须与直接重绘逐字节一致：{point:?}"
            );
        }
    }

    fn render_payload(
        app: &crate::app::App,
        window: crate::window::WindowId,
        payload: &FramePayload,
    ) -> SnapshotImage {
        let target = app.window(window).expect("窗口");
        let size = covering_size(target).expect("覆盖尺寸");
        let mut renderer = offscreen_gpu(size).expect("离屏渲染器");
        upload_atlases(app, &mut renderer);
        let mut frame = FramePlan::new(Plan::Full, true);
        let mut timings = FrameTimings::new();
        renderer
            .submit_snapshot(FrameIndex::from_raw(1), payload, &mut frame, &mut timings)
            .expect("提交合批 payload");
        readback(&mut renderer).expect("读回合批 payload")
    }

    #[test]
    fn merged_glyph_runs_keep_pixels_identical_to_single_run_batches() {
        let _guard = gpu_guard();
        let mut app = TestApp::with_options(crate::window::WindowOptions {
            title: "m2-03 glyph batch".into(),
            size: LogicalSize::new(px(260.0), px(96.0)),
            ..crate::window::WindowOptions::default()
        });
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let backplate = NodeBuilder::text(
            "WWWW",
            TextStylePatch {
                size: Some(px(24.0)),
                color: Some(Color::WHITE),
                ..TextStylePatch::default()
            },
        )
        .layout_override(LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)))
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("text 1");
        let _ = backplate;
        let _second = NodeBuilder::text(
            "MMMM",
            TextStylePatch {
                size: Some(px(24.0)),
                color: Some(Color::srgb(1.0, 0.2, 0.2, 1.0)),
                ..TextStylePatch::default()
            },
        )
        .layout_override(LogicalRect::new(px(140.0), px(8.0), px(110.0), px(40.0)))
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("text 2");
        let _ = app.drain().expect("文本帧");
        let scene = app
            .app()
            .window(window)
            .expect("窗口")
            .pending_scene()
            .cloned()
            .expect("提交 Scene");
        let merged = crate::render::compose::expand_at(&scene, std::time::Instant::now())
            .expect("expand merged");
        let glyph_batches = merged
            .payload
            .batches()
            .iter()
            .filter(|batch| batch.kind == crate::render::frame::BatchKind::GlyphRun)
            .count();
        assert!(
            glyph_batches >= 1,
            "测试场景必须包含 glyph 批次：{:?}",
            merged.payload.batches()
        );
        let multi_run = merged.payload.batches().iter().any(|batch| {
            batch.kind == crate::render::frame::BatchKind::GlyphRun && batch.op_len > 1
        });
        assert!(multi_run, "两个相邻文本节点必须合并为多 run glyph 批次");
        let mut split = crate::render::compose::expand_at(&scene, std::time::Instant::now())
            .expect("expand split");
        split.payload.rebuild_batches_without_glyph_merge();
        assert!(
            split
                .payload
                .batches()
                .iter()
                .filter(|batch| batch.kind == crate::render::frame::BatchKind::GlyphRun)
                .all(|batch| batch.op_len == 1),
            "对照 payload 必须逐 run 发 draw"
        );
        let merged_pixels = render_payload(app.app(), window, &merged.payload);
        let split_pixels = render_payload(app.app(), window, &split.payload);
        assert_eq!(
            merged_pixels.rgba8, split_pixels.rgba8,
            "glyph 合批前后像素必须逐字节一致（quad 位段 run 序号不得错位）"
        );
        let diff = compare_pixels(&merged_pixels, &split_pixels, &[]);
        assert_eq!(diff.span, 0, "glyph 合批像素差必须为 0：{diff:?}");
    }

    #[test]
    fn a_clip_shrunk_to_empty_culls_descendant_pixels_and_restore_repaints_them() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let clip_style = |width: f32| {
            let mut style = StyleBuilder::new()
                .absolute()
                .left(px(10.0))
                .top(px(10.0))
                .size(px(width), px(60.0))
                .build();
            style.clip = crate::paint::style::Clip::Bounds;
            style
        };
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(clip_style(60.0))
                .build(tree, root)
                .expect("clip 容器")
        };
        let child = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(40.0))
                        .top(px(10.0))
                        .size(px(20.0), px(20.0))
                        .build(),
                )
                .paint(blue())
                .build(tree, container)
                .expect("子节点")
        };
        let _ = drain(&mut app);
        let before = baseline(&app);
        assert_eq!(
            pixel_at(&before, (60, 30)),
            BLUE,
            "前置：clip 容器有面积时子节点像素可见"
        );

        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.set_style(container, clip_style(0.0)).expect("容器");
        }
        let _ = drain(&mut app);
        let shrunk = baseline(&app);
        assert_eq!(
            pixel_at(&shrunk, (60, 30)),
            WHITE,
            "clip 缩小到零面积后子节点不得残留像素（完全裁剪）"
        );

        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tree.set_style(container, clip_style(60.0)).expect("容器");
        }
        let _ = drain(&mut app);
        let restored = baseline(&app);
        assert_eq!(
            pixel_at(&restored, (60, 30)),
            BLUE,
            "clip 恢复后子节点像素必须重新绘制"
        );
        let _ = child;
    }

    #[test]
    fn alignment_change_moves_glyph_pixels_without_reshaping_the_text() {
        let _guard = gpu_guard();
        let mut app = TestApp::with_options(crate::window::WindowOptions {
            title: "m4-01 alignment".into(),
            size: crate::math::LogicalSize::new(px(320.0), px(96.0)),
            ..crate::window::WindowOptions::default()
        });
        backdrop(&mut app);
        let window = app.window_id();
        let node = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let root = tree.root();
            let container = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(8.0))
                        .size(px(240.0), px(48.0))
                        .build(),
                )
                .build(tree, root)
                .expect("容器");
            NodeBuilder::text(
                "MMMM",
                TextStylePatch {
                    size: Some(px(32.0)),
                    color: Some(Color::srgb(0.0, 0.0, 0.0, 1.0)),
                    alignment: Some(TextAlign::Left),
                    ..TextStylePatch::default()
                },
            )
            .style(StyleBuilder::new().size(px(240.0), px(48.0)).build())
            .build(tree, container)
            .expect("文本节点")
        };
        let _ = drain(&mut app);
        let left = baseline(&app);
        let region = text_region(&app, node);
        let left_ink = ink_span(&left, region).expect("左对齐必须有字形像素");

        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let mut content = tree.text_content(node).expect("文本内容").clone();
            content.style = content.style.clone().with_alignment(TextAlign::Center);
            tree.set_text_content(node, content);
        }
        app.app_mut()
            .refresh_text(window)
            .expect("窗口")
            .expect("refresh");
        app.app_mut()
            .layout_text(window)
            .expect("窗口")
            .expect("layout");
        app.app_mut().wake();
        let _ = drain(&mut app);
        let centered = baseline(&app);
        let centered_ink = ink_span(&centered, region).expect("居中对齐必须有字形像素");
        assert!(
            centered_ink.0 > left_ink.0 + 20,
            "居中后字形像素必须整体右移：left={left_ink:?} centered={centered_ink:?}"
        );
        assert!(
            centered_ink.1 > left_ink.1 + 20,
            "居中后字形右边界必须右移：left={left_ink:?} centered={centered_ink:?}"
        );
        let shifted = compare_pixels(&left, &centered, &[]);
        assert!(shifted.span > 0, "alignment 变化必须产生像素差异");

        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let mut content = tree.text_content(node).expect("文本内容").clone();
            content.style = content.style.clone().with_alignment(TextAlign::Left);
            tree.set_text_content(node, content);
        }
        app.app_mut()
            .refresh_text(window)
            .expect("窗口")
            .expect("refresh");
        app.app_mut()
            .layout_text(window)
            .expect("窗口")
            .expect("layout");
        app.app_mut().wake();
        let _ = drain(&mut app);
        let restored = baseline(&app);
        let diff = compare_pixels(&left, &restored, &[]);
        assert!(
            diff.span <= 1,
            "恢复左对齐必须回到原像素基线：span={} at {:?}",
            diff.span,
            diff.at
        );
    }

    #[test]
    fn a_fill_palette_handoff_matches_the_ui_tier_pixels_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        let from = Color::srgb(0.0, 0.0, 1.0, 1.0);
        for (case, to) in [
            ("opaque", Color::srgb(1.0, 0.0, 0.0, 1.0)),
            ("translucent", Color::srgb(1.0, 0.0, 0.0, 0.5)),
        ] {
            let paint = PaintSpec {
                background: from,
                ..PaintSpec::default()
            };
            let duration = Duration::from_millis(400);
            let fraction = 0.4;
            let sample_after = duration.mul_f32(fraction);

            let mut palette = TestApp::new();
            let window = palette.window_id();
            let sink = crate::test_support::recording_sink::recording_sink();
            palette
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .attach_frame_sink(sink);
            backdrop(&mut palette);
            let root = palette.app().window(window).expect("窗口").tree().root();
            let node = mount(&mut palette, root, bounds, paint.clone());
            let _ = drain(&mut palette);
            let start = palette.app().frame_time();
            palette
                .app_mut()
                .animate(
                    window,
                    node,
                    AnimationTarget::Fill(to),
                    AnimationSpec::Tween {
                        duration,
                        easing: Easing::Linear,
                    },
                )
                .expect("fill 动画");
            let _ = drain(&mut palette);
            assert!(
                palette.app().palette_handoff_active(window),
                "{case}: 无裁剪叶子必须走 palette 交棒"
            );
            let deadline = start + sample_after;
            let palette_pixels = {
                let window_ref = palette.app().window(window).expect("窗口");
                let size = covering_size(window_ref).expect("尺寸");
                let scale = window_ref.device_pixel_ratio();
                render_offscreen_scene(palette.app(), window_ref, size, scale, deadline)
                    .expect("palette 离屏读回")
            };

            let mut ui = TestApp::new();
            let ui_window = ui.window_id();
            backdrop(&mut ui);
            let ui_root = ui.app().window(ui_window).expect("窗口").tree().root();
            let size = ui.app().window(ui_window).expect("窗口").size();
            let clip = {
                let tree = ui.app_mut().window_mut(ui_window).expect("窗口").tree_mut();
                NodeBuilder::boxed()
                    .style(
                        StyleBuilder::new()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .size(size.width, size.height)
                            .overflow_hidden()
                            .build(),
                    )
                    .build(tree, ui_root)
                    .expect("裁剪容器")
            };
            let ui_node = mount(&mut ui, clip, bounds, paint);
            let _ = drain(&mut ui);
            let ui_start = ui.app().frame_time();
            ui.app_mut()
                .animate(
                    ui_window,
                    ui_node,
                    AnimationTarget::Fill(to),
                    AnimationSpec::Tween {
                        duration,
                        easing: Easing::Linear,
                    },
                )
                .expect("UI 路径 fill 动画");
            ui.advance(sample_after);
            let _ = drain(&mut ui);
            assert!(
                !ui.app().palette_handoff_active(ui_window),
                "{case}: 裁剪子树必须强制 UI 路径"
            );
            let ui_pixels = {
                let window_ref = ui.app().window(ui_window).expect("窗口");
                let size = covering_size(window_ref).expect("尺寸");
                let scale = window_ref.device_pixel_ratio();
                render_offscreen_scene(ui.app(), window_ref, size, scale, ui_start + sample_after)
                    .expect("UI 离屏读回")
            };

            let device = device_rect(&palette, bounds);
            let edges = [
                device.x0.value().max(0) as u32,
                device.x1.value().max(0) as u32,
                device.y0.value().max(0) as u32,
                device.y1.value().max(0) as u32,
            ];
            let (span, compared) = interior_span(&ui_pixels, &palette_pixels, &edges);
            assert!(compared > 0, "{case}: 必须比较到节点内部的真实覆盖像素");
            assert!(
                span <= 1,
                "{case}: palette 交棒与 UI 逐帧路径必须 ≤1 LSB（本机 WARP 实测 0）：span={span}"
            );
            assert_eq!(
                pixel_at(&palette_pixels, (60, 60)),
                WHITE,
                "{case}: 补丁不得泄漏到节点之外的背景"
            );
        }
    }

    #[test]
    fn a_fill_palette_patch_leaves_the_border_color_untouched_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        let paint = PaintSpec {
            background: Color::srgb(0.0, 0.0, 1.0, 1.0),
            border: Some(Border {
                width: px(4.0),
                color: Color::WHITE,
            }),
            ..PaintSpec::default()
        };
        let duration = Duration::from_millis(400);
        let sample_after = duration.mul_f32(0.5);

        let mut palette = TestApp::new();
        let window = palette.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        palette
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut palette);
        let root = palette.app().window(window).expect("窗口").tree().root();
        let node = mount(&mut palette, root, bounds, paint);
        let _ = drain(&mut palette);
        let before = baseline(&palette);
        assert_eq!(
            pixel_at(&before, (121, 130)),
            WHITE,
            "前置：内圈边框像素必须是白色"
        );
        let start = palette.app().frame_time();
        palette
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        let _ = drain(&mut palette);
        assert!(
            palette.app().palette_handoff_active(window),
            "有纯色填充的带边框叶子必须走 palette 交棒"
        );
        let mid = {
            let window_ref = palette.app().window(window).expect("窗口");
            let size = covering_size(window_ref).expect("尺寸");
            let scale = window_ref.device_pixel_ratio();
            render_offscreen_scene(palette.app(), window_ref, size, scale, start + sample_after)
                .expect("离屏读回")
        };
        assert_ne!(
            pixel_at(&mid, (180, 130)),
            pixel_at(&before, (180, 130)),
            "填充色必须真的被补丁重染色"
        );
        assert_eq!(
            pixel_at(&mid, (121, 130)),
            pixel_at(&before, (121, 130)),
            "不透明边框的颜色不得被 fill 补丁染色"
        );
    }

    #[test]
    fn a_fill_on_a_shadowed_node_patches_the_render_thread_and_keeps_the_shadow_color() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut app);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = mount(
            &mut app,
            root,
            bounds,
            PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                shadows: Shadows::new([ShadowSpec {
                    offset: LogicalPoint::new(px(0.0), px(6.0)),
                    blur: px(10.0),
                    spread: px(0.0),
                    color: Color::BLACK.with_opacity(0.6),
                }]),
                ..PaintSpec::default()
            },
        );
        let _ = drain(&mut app);
        let before = baseline(&app);
        assert_ne!(
            pixel_at(&before, (180, 182)),
            WHITE,
            "前置：阴影必须真的落在节点下方像素"
        );
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        app.advance(Duration::from_millis(200));
        let _ = drain(&mut app);
        assert!(
            app.app().palette_handoff_active(window),
            "带阴影的 chunk 也必须走渲染线程颜色补丁（Fill 不再回退 UI）"
        );
        let after = offscreen_at(&app, window, app.app().frame_time());
        assert_ne!(
            pixel_at(&after, (180, 130)),
            pixel_at(&before, (180, 130)),
            "渲染线程补丁必须真的推进填充色"
        );
        assert_eq!(
            pixel_at(&after, (180, 182)),
            pixel_at(&before, (180, 182)),
            "fill 通道只覆盖背景，不得改写阴影颜色"
        );
    }

    #[test]
    fn a_fill_animation_on_a_gradient_node_stays_pixel_identical_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut app);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = mount(
            &mut app,
            root,
            bounds,
            PaintSpec {
                gradient: Some(Gradient {
                    from: Color::WHITE,
                    to: Color::BLACK,
                    kind: GradientKind::Horizontal,
                }),
                ..PaintSpec::default()
            },
        );
        let _ = drain(&mut app);
        let before = baseline(&app);
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            )
            .expect("渐变 fill 动画");
        app.advance(Duration::from_millis(160));
        let _ = drain(&mut app);
        assert!(
            app.app().palette_handoff_active(window),
            "渐变节点也必须交渲染线程（Fill 对渐变是 no-op，不得回退 UI）"
        );
        let after = offscreen_at(&app, window, app.app().frame_time());
        let device = device_rect(&app, bounds);
        let span = region_diff(
            &before,
            &after,
            device.x0.value().max(0) as u32 + 1,
            device.y0.value().max(0) as u32 + 1,
            (device.x1.value() - 2).max(0) as u32,
            (device.y1.value() - 2).max(0) as u32,
        );
        assert_eq!(
            span, 0,
            "Fill 对渐变节点必须是像素级 no-op（与 UI 语义一致）：span={span}"
        );
    }

    fn color_parity_pixels(
        bounds: LogicalRect,
        paint: PaintSpec,
        target: AnimationTarget,
        duration: Duration,
        fraction: f32,
    ) -> (SnapshotImage, SnapshotImage, TestApp, TestApp) {
        let sample_after = duration.mul_f32(fraction);
        let mut palette = TestApp::new();
        let window = palette.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        palette
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut palette);
        let root = palette.app().window(window).expect("窗口").tree().root();
        let node = mount(&mut palette, root, bounds, paint.clone());
        let _ = drain(&mut palette);
        let start = palette.app().frame_time();
        palette
            .app_mut()
            .animate(
                window,
                node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("palette 路径动画");
        let _ = drain(&mut palette);
        assert!(
            palette.app().palette_handoff_active(window),
            "palette 路径必须建立渲染线程颜色补丁"
        );
        let palette_pixels = offscreen_at(&palette, window, start + sample_after);

        let mut ui = TestApp::new();
        let ui_window = ui.window_id();
        backdrop(&mut ui);
        let ui_root = ui.app().window(ui_window).expect("窗口").tree().root();
        let ui_node = mount(&mut ui, ui_root, bounds, paint);
        let _ = drain(&mut ui);
        let ui_start = ui.app().frame_time();
        ui.app_mut()
            .animate(
                ui_window,
                ui_node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("UI 路径动画");
        ui.advance(sample_after);
        let _ = drain(&mut ui);
        let ui_pixels = offscreen_at(&ui, ui_window, ui_start + sample_after);
        (palette_pixels, ui_pixels, palette, ui)
    }

    fn assert_region_span(
        reference: &SnapshotImage,
        actual: &SnapshotImage,
        region: DeviceRect,
        label: &str,
    ) -> u32 {
        let x0 = region.x0.value().max(0) as u32;
        let y0 = region.y0.value().max(0) as u32;
        let x1 = (region.x1.value().max(0) as u32).min(reference.width);
        let y1 = (region.y1.value().max(0) as u32).min(reference.height);
        assert!(x1 > x0 && y1 > y0, "{label}: 比较区域必须非空");
        let mut span = 0u8;
        for y in y0..y1 {
            for x in x0..x1 {
                let left = pixel_at(reference, (x, y));
                let right = pixel_at(actual, (x, y));
                for channel in 0..4 {
                    span = span.max(left[channel].abs_diff(right[channel]));
                }
            }
        }
        assert!(
            span <= 1,
            "{label}: 渲染线程补丁与 UI 参考必须 ≤1 LSB：span={span}"
        );
        u32::from(span)
    }

    #[test]
    fn a_border_palette_handoff_matches_the_ui_tier_pixels_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        for (case, to) in [
            ("opaque", Color::srgb(1.0, 0.0, 0.0, 1.0)),
            ("translucent", Color::srgb(1.0, 0.0, 0.0, 0.5)),
        ] {
            let paint = PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                border: Some(Border {
                    width: px(6.0),
                    color: Color::WHITE,
                }),
                ..PaintSpec::default()
            };
            let duration = Duration::from_millis(400);
            let (palette_pixels, ui_pixels, palette, _ui) =
                color_parity_pixels(bounds, paint, AnimationTarget::Border(to), duration, 0.4);
            let device = device_rect(&palette, bounds);
            assert_region_span(
                &ui_pixels,
                &palette_pixels,
                device,
                &format!("border/{case}"),
            );
            let center = (
                device.x0.value().max(0) as u32 + 4,
                (device.y0.value() + device.y1.value()) as u32 / 2,
            );
            assert_eq!(
                pixel_at(&palette_pixels, center),
                pixel_at(&ui_pixels, center),
                "border/{case}: 边框像素必须逐字节一致"
            );
        }
    }

    #[test]
    fn a_foreground_palette_handoff_matches_the_ui_tier_glyph_pixels_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(60.0), px(60.0), px(220.0), px(40.0));
        let duration = Duration::from_millis(400);
        let target = AnimationTarget::Foreground(Color::srgb(1.0, 0.0, 0.0, 1.0));
        let sample_after = duration.mul_f32(0.4);

        let mut palette = TestApp::new();
        let window = palette.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        palette
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut palette);
        let root = palette.app().window(window).expect("窗口").tree().root();
        let node = {
            let tree = palette
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut();
            NodeBuilder::text(
                smol_str::SmolStr::new_static("Kytrix 前景"),
                TextStylePatch {
                    size: Some(px(28.0)),
                    ..TextStylePatch::default()
                },
            )
            .layout_override(bounds)
            .build(tree, root)
            .expect("文本节点")
        };
        let _ = drain(&mut palette);
        let start = palette.app().frame_time();
        palette
            .app_mut()
            .animate(
                window,
                node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("palette 前景动画");
        let _ = drain(&mut palette);
        assert!(
            palette.app().palette_handoff_active(window),
            "文本前景色必须走渲染线程补丁"
        );
        let palette_pixels = offscreen_at(&palette, window, start + sample_after);

        let mut ui = TestApp::new();
        let ui_window = ui.window_id();
        backdrop(&mut ui);
        let ui_root = ui.app().window(ui_window).expect("窗口").tree().root();
        let ui_node = {
            let tree = ui.app_mut().window_mut(ui_window).expect("窗口").tree_mut();
            NodeBuilder::text(
                smol_str::SmolStr::new_static("Kytrix 前景"),
                TextStylePatch {
                    size: Some(px(28.0)),
                    ..TextStylePatch::default()
                },
            )
            .layout_override(bounds)
            .build(tree, ui_root)
            .expect("文本节点")
        };
        let _ = drain(&mut ui);
        let ui_start = ui.app().frame_time();
        ui.app_mut()
            .animate(
                ui_window,
                ui_node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("UI 前景动画");
        ui.advance(sample_after);
        let _ = drain(&mut ui);
        let ui_pixels = offscreen_at(&ui, ui_window, ui_start + sample_after);
        let region = palette
            .app()
            .window(window)
            .expect("窗口")
            .device_pixel_ratio()
            .to_covering_device_rect(bounds);
        assert_region_span(&ui_pixels, &palette_pixels, region, "text foreground");
        assert_ne!(
            pixel_at(&palette_pixels, (70, 75)),
            pixel_at(&palette_pixels, (70, 130)),
            "前景补丁不得越过文本/背景边界泄漏"
        );
    }

    fn png_fixture(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let pixels: Vec<u8> = std::iter::repeat_n(color, (width * height) as usize)
            .flatten()
            .collect();
        let image = image::RgbaImage::from_raw(width, height, pixels).expect("raw bitmap");
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    fn icon_parity_pixels(
        bounds: LogicalRect,
        duration: Duration,
        fraction: f32,
    ) -> (SnapshotImage, SnapshotImage) {
        let sample_after = duration.mul_f32(fraction);
        let target = AnimationTarget::Foreground(Color::srgb(1.0, 0.0, 0.0, 1.0));
        let bytes = png_fixture(16, 16, [255, 255, 255, 255]);

        let mut palette = TestApp::new();
        let window = palette.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        palette
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut palette);
        let node = {
            let image = palette
                .app_mut()
                .insert_bitmap_for_window(window, &bytes)
                .expect("插入位图");
            let tree = palette
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut();
            let root = tree.root();
            NodeBuilder::image(image.id(), crate::node::image::ImageFit::Fill)
                .image_modulation(Color::WHITE)
                .layout_override(bounds)
                .build(tree, root)
                .expect("图标节点")
        };
        let _ = drain(&mut palette);
        let start = palette.app().frame_time();
        palette
            .app_mut()
            .animate(
                window,
                node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("palette 图标前景动画");
        let _ = drain(&mut palette);
        assert!(
            palette.app().palette_handoff_active(window),
            "图标前景色必须走渲染线程补丁（Image modulation 通道）"
        );
        let palette_pixels = offscreen_at(&palette, window, start + sample_after);

        let mut ui = TestApp::new();
        let ui_window = ui.window_id();
        backdrop(&mut ui);
        let ui_node = {
            let image = ui
                .app_mut()
                .insert_bitmap_for_window(ui_window, &bytes)
                .expect("插入位图");
            let tree = ui.app_mut().window_mut(ui_window).expect("窗口").tree_mut();
            let root = tree.root();
            NodeBuilder::image(image.id(), crate::node::image::ImageFit::Fill)
                .image_modulation(Color::WHITE)
                .layout_override(bounds)
                .build(tree, root)
                .expect("图标节点")
        };
        let _ = drain(&mut ui);
        let ui_start = ui.app().frame_time();
        ui.app_mut()
            .animate(
                ui_window,
                ui_node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("UI 图标前景动画");
        ui.advance(sample_after);
        let _ = drain(&mut ui);
        let ui_pixels = offscreen_at(&ui, ui_window, ui_start + sample_after);
        (palette_pixels, ui_pixels)
    }

    #[test]
    fn an_icon_foreground_palette_handoff_matches_the_ui_tier_pixels_on_warp() {
        let _guard = gpu_guard();
        let bounds = LogicalRect::new(px(140.0), px(110.0), px(64.0), px(64.0));
        let (palette_pixels, ui_pixels) =
            icon_parity_pixels(bounds, Duration::from_millis(400), 0.4);

        let edges = [
            bounds.origin.x.value() as u32,
            (bounds.origin.x + bounds.size.width).value() as u32,
            bounds.origin.y.value() as u32,
            (bounds.origin.y + bounds.size.height).value() as u32,
        ];
        let (span, compared) = interior_span(&ui_pixels, &palette_pixels, &edges);
        assert!(compared > 0, "图标区域必须有可比较像素");
        assert!(span <= 1, "图标前景色补丁必须 ≤1 LSB：span={span}");
        assert_ne!(
            pixel_at(&palette_pixels, (170, 140)),
            pixel_at(&ui_pixels, (0, 0)),
            "图标调制色必须真的被前景补丁改变"
        );
    }

    #[test]
    fn a_clipped_multi_primitive_color_transition_matches_the_ui_tier_on_warp() {
        let _guard = gpu_guard();
        let duration = Duration::from_millis(400);
        let sample_after = duration.mul_f32(0.4);
        let paint = PaintSpec {
            background: Color::srgb(0.0, 0.0, 1.0, 1.0),
            border: Some(Border {
                width: px(6.0),
                color: Color::WHITE,
            }),
            ..PaintSpec::default()
        };

        let mut palette = TestApp::new();
        let window = palette.window_id();
        let sink = crate::test_support::recording_sink::recording_sink();
        palette
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        backdrop(&mut palette);
        let node = {
            let tree = palette
                .app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut();
            let root = tree.root();
            let clip = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(140.0))
                        .top(px(120.0))
                        .size(px(160.0), px(120.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("裁剪容器");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(20.0), px(20.0), px(120.0), px(80.0)))
                .paint(paint.clone())
                .build(tree, clip)
                .expect("交互块")
        };
        let _ = drain(&mut palette);
        {
            let tree = palette.app().window(window).expect("窗口").tree();
            assert!(
                tree.chunk_origin(node).is_none(),
                "前置：裁剪祖先下的交互块必须走烘焙路径"
            );
        }
        let start = palette.app().frame_time();
        palette
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("palette fill");
        palette
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Border(Color::srgb(0.0, 1.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("palette border");
        let _ = drain(&mut palette);
        assert!(
            palette.app().palette_handoff_active(window),
            "裁剪的多图元交互块必须走渲染线程颜色补丁"
        );
        let palette_pixels = offscreen_at(&palette, window, start + sample_after);

        let mut ui = TestApp::new();
        let ui_window = ui.window_id();
        backdrop(&mut ui);
        let ui_node = {
            let tree = ui.app_mut().window_mut(ui_window).expect("窗口").tree_mut();
            let root = tree.root();
            let clip = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(140.0))
                        .top(px(120.0))
                        .size(px(160.0), px(120.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("裁剪容器");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(20.0), px(20.0), px(120.0), px(80.0)))
                .paint(paint)
                .build(tree, clip)
                .expect("交互块")
        };
        let _ = drain(&mut ui);
        let ui_start = ui.app().frame_time();
        ui.app_mut()
            .animate(
                ui_window,
                ui_node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("UI fill");
        ui.app_mut()
            .animate(
                ui_window,
                ui_node,
                AnimationTarget::Border(Color::srgb(0.0, 1.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("UI border");
        ui.advance(sample_after);
        let _ = drain(&mut ui);
        let ui_pixels = offscreen_at(&ui, ui_window, ui_start + sample_after);
        let region = palette
            .app()
            .window(window)
            .expect("窗口")
            .device_pixel_ratio()
            .to_covering_device_rect(LogicalRect::new(px(160.0), px(140.0), px(120.0), px(80.0)));
        assert_region_span(
            &ui_pixels,
            &palette_pixels,
            region,
            "clipped multi-primitive",
        );
    }

    fn text_region(app: &TestApp, node: NodeId) -> DeviceRect {
        let window = app.app().window(app.window_id()).expect("窗口");
        let bounds = window.tree().get(node).expect("文本节点").layout().bounds;
        window.device_pixel_ratio().to_covering_device_rect(bounds)
    }

    fn ink_span(image: &SnapshotImage, region: DeviceRect) -> Option<(u32, u32)> {
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        let y0 = region.y0.value().max(0) as u32;
        let y1 = (region.y1.value().max(0) as u32).min(image.height);
        let x0 = region.x0.value().max(0) as u32;
        let x1 = (region.x1.value().max(0) as u32).min(image.width);
        for y in y0..y1 {
            for x in x0..x1 {
                let value = pixel(image, x, y);
                if value[3] > 0 && value.iter().take(3).all(|channel| *channel < 200) {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        (min_x != u32::MAX).then_some((min_x, max_x))
    }

    #[test]
    fn a_color_transition_keeps_advancing_after_an_unrelated_repaint_commits() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let target_bounds = LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0));
        let target = mount(&mut app, root, target_bounds, blue());
        let other_bounds = LogicalRect::new(px(520.0), px(140.0), px(60.0), px(60.0));
        let tint = app.app_mut().signal(Color::srgb(0.0, 0.0, 1.0, 1.0));
        let source = tint;
        let _other = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(other_bounds)
                .paint(blue())
                .bind_style(move |cx| crate::paint::style::StylePatch {
                    background: Some(*cx.read(&source)),
                    ..crate::paint::style::StylePatch::default()
                })
                .build(tree, root)
                .expect("无关节点")
        };
        let warm = drain(&mut app);
        let mut pixels = harness(&app);
        let first = replay_record(&app, &mut pixels, &warm);
        assert!(matches!(first, PixelFrame::Full(_)), "首帧必须整帧建立");
        assert_baseline_opaque(&app);
        let center = point_inside(target_bounds);
        let start_color = pixel_at(pixels_of(&first), center);
        assert_eq!(start_color, BLUE);
        attach_handoff_sink(&mut app);

        app.app_mut()
            .animate(
                window,
                target,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(600),
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        let start = app.app().frame_time();
        let handoff_at = start + Duration::from_millis(16);
        commit_frame_at(&mut app, handoff_at);
        let handoff = app.frame_record().clone();
        assert!(handoff.rendered, "handoff 帧必须提交");
        let handoff_frame = pixels
            .present_record_at(app.app(), window, &handoff, handoff_at)
            .expect("handoff 帧");
        assert_incremental(&handoff_frame);
        let handoff_full = offscreen_at(&app, window, handoff_at);
        let handoff_diff = compare_pixels(&handoff_full, pixels_of(&handoff_frame), &[]);
        assert!(
            handoff_diff.span <= DAMAGE_PAD as u8,
            "handoff 增量帧必须与整帧基线一致：span={} at {:?}",
            handoff_diff.span,
            handoff_diff.at
        );
        let handoff_pixels = pixels_of(&handoff_frame).clone();
        let handoff_color = pixel_at(&handoff_pixels, center);
        assert_ne!(handoff_color, start_color, "handoff 帧必须采到颜色中间态");

        app.advance(Duration::from_millis(120));
        app.app_mut().write(&tint, Color::srgb(1.0, 0.0, 0.0, 1.0));
        let repaint_at = start + Duration::from_millis(136);
        commit_frame_at(&mut app, repaint_at);
        let repaint = app.frame_record().clone();
        assert!(repaint.rendered, "无关重绘帧必须提交");
        assert!(
            !damage_covers(&repaint.damage, device_rect(&app, target_bounds)),
            "前置条件：无关重绘的 scene damage 不得覆盖颜色动画节点：{:?}",
            repaint.damage
        );
        let frame = pixels
            .present_record_at(app.app(), window, &repaint, repaint_at)
            .expect("并发重绘帧");
        assert_incremental(&frame);
        let after_color = pixel_at(pixels_of(&frame), center);
        assert_ne!(
            after_color, handoff_color,
            "并发重绘提交新 scene 后颜色补丁必须继续推进（实际冻结在 {handoff_color:?}）"
        );
        let reference = offscreen_at(&app, window, repaint_at);
        let diff = compare_pixels(&reference, pixels_of(&frame), &[]);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "并发重绘后的颜色帧必须与整帧基线一致：span={} at {:?}",
            diff.span,
            diff.at
        );
        assert_changes_within_damage(&handoff_pixels, &frame);
    }
    fn group_with_color_child(
        app: &mut TestApp,
        origin: LogicalPoint,
        opacity: f32,
        child_bounds: LogicalRect,
    ) -> (NodeId, NodeId) {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let opacity = app.app_mut().signal(opacity);
        let source = opacity;
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let group = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                origin.x,
                origin.y,
                px(160.0),
                px(160.0),
            )))
            .bind_style(move |cx| crate::paint::style::StylePatch {
                opacity: Some(*cx.read(&source)),
                ..crate::paint::style::StylePatch::default()
            })
            .build(tree, root)
            .expect("层组");
        let _filler = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(0.0),
                px(0.0),
                px(80.0),
                px(80.0),
            )))
            .paint(PaintSpec {
                background: Color::srgb(1.0, 0.0, 0.0, 1.0),
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("组内静态子节点");
        let child = NodeBuilder::boxed()
            .style(absolute_at(child_bounds))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 1.0, 0.0, 1.0),
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("组内颜色子节点");
        (group, child)
    }

    #[test]
    fn a_color_transition_inside_a_composited_group_advances_on_the_render_thread() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let origin = LogicalPoint::new(px(300.0), px(120.0));
        let child_bounds = LogicalRect::new(px(20.0), px(20.0), px(60.0), px(60.0));
        let (group, child) = group_with_color_child(&mut app, origin, 0.5, child_bounds);
        let _ = group;
        let repaint_bounds = LogicalRect::new(px(600.0), px(300.0), px(40.0), px(40.0));
        let repaint_tint = app.app_mut().signal(Color::srgb(0.0, 0.0, 1.0, 1.0));
        let repaint_source = repaint_tint;
        {
            let root = app.app().window(window).expect("窗口").tree().root();
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(repaint_bounds)
                .paint(blue())
                .bind_style(move |cx| crate::paint::style::StylePatch {
                    background: Some(*cx.read(&repaint_source)),
                    ..crate::paint::style::StylePatch::default()
                })
                .build(tree, root)
                .expect("层外重绘节点");
        }
        let warm = drain(&mut app);
        assert_eq!(published_layers(&app).len(), 1, "α 组必须真的产出一层");
        let mut pixels = harness(&app);
        let first = replay_record(&app, &mut pixels, &warm);
        assert!(matches!(first, PixelFrame::Full(_)));
        let center = (
            (origin.x + child_bounds.origin.x + px(40.0)).value() as u32,
            (origin.y + child_bounds.origin.y + px(40.0)).value() as u32,
        );
        let start_color = pixel_at(pixels_of(&first), center);
        assert_ne!(start_color, WHITE, "层内子节点必须画出绿色");
        attach_handoff_sink(&mut app);

        app.app_mut()
            .animate(
                window,
                child,
                AnimationTarget::Fill(Color::srgb(0.0, 0.0, 1.0, 1.0)),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(600),
                    easing: Easing::Linear,
                },
            )
            .expect("层内 fill 动画");
        let start = app.app().frame_time();
        let handoff_at = start + Duration::from_millis(16);
        commit_frame_at(&mut app, handoff_at);
        let handoff = app.frame_record().clone();
        assert!(handoff.rendered, "层内 handoff 帧必须提交");
        let handoff_frame = pixels
            .present_record_at(app.app(), window, &handoff, handoff_at)
            .expect("层内 handoff 帧");
        assert_incremental(&handoff_frame);
        let handoff_pixels = pixels_of(&handoff_frame).clone();
        let handoff_color = pixel_at(&handoff_pixels, center);
        assert_ne!(handoff_color, start_color, "handoff 帧必须采到颜色中间态");

        app.advance(Duration::from_millis(120));
        app.app_mut()
            .write(&repaint_tint, Color::srgb(1.0, 0.0, 0.0, 1.0));
        let repaint_at = start + Duration::from_millis(136);
        commit_frame_at(&mut app, repaint_at);
        let repaint = app.frame_record().clone();
        assert!(repaint.rendered, "层外重绘帧必须提交");
        let frame = pixels
            .present_record_at(app.app(), window, &repaint, repaint_at)
            .expect("层内容重放帧");
        assert_incremental(&frame);
        let after_color = pixel_at(pixels_of(&frame), center);
        assert_ne!(
            after_color, handoff_color,
            "层内颜色补丁必须让离屏层内容按新调色板重录（实际冻结在 {handoff_color:?}）"
        );
        let reference = offscreen_at(&app, window, repaint_at);
        let diff = compare_pixels(&reference, pixels_of(&frame), &[]);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "层内颜色帧必须与整帧基线一致：span={} at {:?}",
            diff.span,
            diff.at
        );
        assert_changes_within_damage(&handoff_pixels, &frame);
    }
    #[test]
    fn a_rotate_and_scale_ui_animation_damages_every_rendered_pixel() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(40.0))
                        .top(px(40.0))
                        .size(px(360.0), px(360.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("裁剪容器")
        };
        let leaf_bounds = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0));
        let leaf = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .layout_override(leaf_bounds)
                .paint(blue_fill())
                .build(tree, container)
                .expect("裁剪叶子")
        };
        let warm = drain(&mut app);
        let mut pixels = harness(&app);
        let first = replay_record(&app, &mut pixels, &warm);
        assert!(matches!(first, PixelFrame::Full(_)));
        assert_baseline_opaque(&app);

        let spec = AnimationSpec::Tween {
            duration: Duration::from_millis(800),
            easing: Easing::Linear,
        };
        app.app_mut()
            .animate(
                window,
                leaf,
                AnimationTarget::Scale(Vec2::new(2.0, 2.0)),
                spec,
            )
            .expect("scale");
        app.app_mut()
            .animate(
                window,
                leaf,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec,
            )
            .expect("rotate");
        for _ in 0..3 {
            app.advance(Duration::from_millis(16));
            let _ = drain(&mut app);
        }
        app.advance(Duration::from_millis(600));
        let record = drain(&mut app);
        assert!(!record.damage_full, "旋转+缩放帧必须是增量帧");
        let at = app.app().frame_time();
        let frame = pixels
            .present_record_at(app.app(), window, &record, at)
            .expect("重放旋转缩放帧");
        assert_incremental(&frame);
        let reference = offscreen_at(&app, window, at);
        let diff = compare_pixels(&reference, pixels_of(&frame), &[]);
        assert!(
            diff.span <= DAMAGE_PAD as u8,
            "rotate×scale 的 damage 必须覆盖全部渲染像素：span={} at {:?}",
            diff.span,
            diff.at
        );
    }

    #[test]
    fn a_rotated_leaf_inside_a_scaled_popup_turns_about_its_visual_center() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        tree.set_popup_scale_baking(true);
        let group = NodeBuilder::boxed()
            .style(absolute_at(LogicalRect::new(
                px(0.0),
                px(0.0),
                px(200.0),
                px(200.0),
            )))
            .build(tree, root)
            .expect("popup 组");
        let leaf_bounds = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0));
        let leaf = NodeBuilder::boxed()
            .layout_override(leaf_bounds)
            .paint(blue_fill())
            .build(tree, group)
            .expect("popup 叶子");
        tree.set_popup_transform(
            group,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 1.0,
                scale: 0.5,
                pivot: LogicalPoint::new(px(100.0), px(100.0)),
                blocked: false,
            }),
        );
        let _ = drain(&mut app);
        app.app_mut()
            .animate(
                window,
                leaf,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("popup 内旋转");
        let _ = drain(&mut app);
        let pixels = baseline(&app);
        assert_eq!(
            pixel_at(&pixels, (115, 95)),
            BLUE,
            "反向旋转必须围绕缩放后的视觉中心：该点在新枢轴下应落在旋转矩形内"
        );
        assert_eq!(
            pixel_at(&pixels, (105, 105)),
            WHITE,
            "缩放并旋转后原左上角必须回到背景"
        );
    }

    #[test]
    fn the_persistent_target_reports_the_expanded_plan_damage() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = mount(
            &mut app,
            root,
            LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0)),
            blue_fill(),
        );
        let warm = drain(&mut app);
        let mut pixels = harness(&app);
        assert!(matches!(
            replay_record(&app, &mut pixels, &warm),
            PixelFrame::Full(_)
        ));
        let before = pixels.readback().expect("读回");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            )
            .expect("fill");
        app.advance(Duration::from_millis(16));
        let _ = drain(&mut app);
        app.advance(Duration::from_millis(100));
        let record = drain(&mut app);
        let at = app.app().frame_time();
        let frame = pixels
            .present_record_at(app.app(), window, &record, at)
            .expect("重放颜色帧");
        let PixelFrame::Incremental { damage, .. } = &frame else {
            panic!("颜色补丁帧必须是增量帧");
        };
        assert!(
            damage_covers(
                damage,
                device_rect(
                    &app,
                    LogicalRect::new(px(120.0), px(90.0), px(120.0), px(80.0))
                )
            ),
            "展开计划 damage 必须覆盖颜色节点屏幕矩形：{damage:?}"
        );
        assert_changes_within_damage(&before, &frame);
    }

    #[test]
    fn dense_digits_and_cjk_render_with_stable_pixels() {
        let _guard = gpu_guard();
        let mut app = TestApp::with_options(crate::window::WindowOptions {
            title: "m4-04a dense text".into(),
            size: crate::math::LogicalSize::new(px(320.0), px(160.0)),
            ..crate::window::WindowOptions::default()
        });
        backdrop(&mut app);
        let window = app.window_id();
        let (digits, cjk) = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let root = tree.root();
            let digits = NodeBuilder::text(
                "1234567890.55",
                TextStylePatch {
                    size: Some(px(24.0)),
                    color: Some(Color::srgb(0.0, 0.0, 0.0, 1.0)),
                    ..TextStylePatch::default()
                },
            )
            .layout_override(LogicalRect::new(px(10.0), px(10.0), px(280.0), px(40.0)))
            .build(tree, root)
            .expect("数字文本");
            let cjk = NodeBuilder::text(
                "汉字测试文本",
                TextStylePatch {
                    size: Some(px(24.0)),
                    color: Some(Color::srgb(0.0, 0.0, 0.0, 1.0)),
                    ..TextStylePatch::default()
                },
            )
            .layout_override(LogicalRect::new(px(10.0), px(70.0), px(280.0), px(40.0)))
            .build(tree, root)
            .expect("CJK 文本");
            (digits, cjk)
        };
        let _ = drain(&mut app);
        let pixels = baseline(&app);
        let digit_region = text_region(&app, digits);
        let cjk_region = text_region(&app, cjk);
        let digit_ink = ink_span(&pixels, digit_region).expect("数字必须有字形像素");
        let cjk_ink = ink_span(&pixels, cjk_region).expect("CJK 必须有字形像素");
        assert!(
            digit_ink.1 - digit_ink.0 > 60,
            "密集数字字形宽度必须合理：{digit_ink:?}"
        );
        assert!(
            cjk_ink.1 - cjk_ink.0 > 60,
            "CJK 字形宽度必须合理：{cjk_ink:?}"
        );
        if let Ok(dir) = std::env::var("KYTRIX_M4_04A_PNG_DIR") {
            std::fs::create_dir_all(&dir).expect("创建 PNG 目录");
            image::save_buffer(
                std::path::Path::new(&dir).join("dense_digits_cjk.png"),
                &pixels.rgba8,
                pixels.width,
                pixels.height,
                image::ColorType::Rgba8,
            )
            .expect("导出 PNG");
        }
    }
}
