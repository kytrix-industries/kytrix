#[cfg(test)]
use crate::render::delta::{ScrollDelta, ScrollTable};
#[cfg(test)]
use crate::render::frame::FramePayload;
use crate::{
    app::App,
    error::{EngineError, PixelHarnessCause},
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp},
    paint::atlas::AtlasKind,
    render::{
        DirtyRects,
        backend::compositor::GpuRenderer,
        compositor::{FramePlan, Plan, plan},
        damage::DamageSummary,
        timer::FrameTimings,
    },
    test_support::{
        record::FrameRecord,
        snapshot::{SnapshotError, SnapshotImage},
    },
    window::{FrameIndex, Window, WindowId},
};

pub type ScrollSlot = (LogicalPoint, DeviceRect);

#[cfg(test)]
fn attach_palette(window: &Window, payload: &mut FramePayload) {
    payload.set_palette(Some(window.tree().chains().palette_payload()));
}

#[cfg(test)]
pub(crate) fn attach_layers(window: &Window, payload: &mut FramePayload) {
    let layers = window.tree().layers().published();
    payload.set_layers(Some(layers));
}

pub fn render_offscreen(
    app: &App,
    window: &Window,
    size: (u32, u32),
    _scale: DevicePixelRatio,
    _scroll: &[ScrollSlot],
) -> Result<SnapshotImage, EngineError> {
    render_offscreen_scene(app, window, size, std::time::Instant::now())
}

#[cfg(test)]
pub(crate) fn render_offscreen_painted(
    app: &App,
    window: &Window,
    size: (u32, u32),
    scale: DevicePixelRatio,
    scroll: &[crate::render::delta::ScrollSlotPaint],
) -> Result<SnapshotImage, EngineError> {
    let (offsets, clip) = painted_scroll_payload(scroll, scale);
    render_offscreen_payload(app, window, size, offsets, clip)
}

#[cfg(test)]
fn render_offscreen_payload(
    app: &App,
    window: &Window,
    size: (u32, u32),
    offsets: Vec<[f32; 2]>,
    clip: Vec<[i32; 4]>,
) -> Result<SnapshotImage, EngineError> {
    let mut renderer = offscreen_gpu(size)?;
    upload_atlases(app, &mut renderer);
    let buffer = inline_buffer(window)?;
    let mut payload = FramePayload::full(buffer, offsets, clip);
    attach_palette(window, &mut payload);
    attach_layers(window, &mut payload);
    let mut frame = FramePlan::new(Plan::Full, true);
    let mut timings = FrameTimings::new();
    renderer.submit_snapshot(FrameIndex::from_raw(1), &payload, &mut frame, &mut timings)?;
    readback(&mut renderer)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn render_offscreen_scene(
    app: &App,
    window: &Window,
    size: (u32, u32),
    now: std::time::Instant,
) -> Result<SnapshotImage, EngineError> {
    let scene = window
        .pending_scene()
        .cloned()
        .ok_or(EngineError::PixelHarness {
            cause: PixelHarnessCause::NoCommittedFrame,
        })?;
    let mut renderer = offscreen_gpu(size)?;
    upload_atlases(app, &mut renderer);
    let expanded = crate::render::compose::expand_at(&scene, now, now)?;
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

#[cfg(test)]
pub(crate) fn render_offscreen_frame_payload(
    app: &App,
    size: (u32, u32),
    payload: &FramePayload,
    plan: Plan,
) -> Result<SnapshotImage, EngineError> {
    let mut renderer = offscreen_gpu(size)?;
    upload_atlases(app, &mut renderer);
    let mut frame = FramePlan::new(plan, true);
    let mut timings = FrameTimings::new();
    renderer.submit_snapshot(FrameIndex::from_raw(1), payload, &mut frame, &mut timings)?;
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
    bounds: DeviceRect,
}

impl PersistentPixels {
    pub fn new(app: &App, window: WindowId) -> Result<Self, EngineError> {
        let target = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?;
        let surface = covering_size(target)?;
        Ok(Self {
            renderer: offscreen_gpu(surface)?,
            surface,
            bounds: surface_bounds(surface),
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
        let now = std::time::Instant::now();
        let expanded = crate::render::compose::expand_at(scene, now, now)?;
        let damage = record.damage.clone();
        let plan = if record.damage_full {
            Plan::Full
        } else {
            plan(
                DamageSummary {
                    full: false,
                    rects: damage.len(),
                },
                &damage,
                self.bounds,
            )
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

    #[cfg(test)]
    pub(crate) fn render_stats(&self) -> crate::render::RenderStats {
        self.renderer.observed_stats()
    }

    #[cfg(test)]
    pub(crate) fn layer_pool_report(&self) -> crate::window::resources::LayerPoolReport {
        crate::window::resources::LayerPoolReport::from(self.renderer.layer_pool_report())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelDiff {
    pub span: u8,
    pub at: (u32, u32),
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

#[cfg(test)]
fn inline_buffer(window: &Window) -> Result<&crate::paint::instance::InstanceBuffer, EngineError> {
    window.instance_buffer().ok_or(EngineError::PixelHarness {
        cause: PixelHarnessCause::NotInlineWindow,
    })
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

fn surface_bounds(surface: (u32, u32)) -> DeviceRect {
    DeviceRect::new(dp(0), dp(0), dp(surface.0 as i32), dp(surface.1 as i32))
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

#[cfg(test)]
pub(crate) fn painted_scroll_payload(
    scroll: &[crate::render::delta::ScrollSlotPaint],
    scale: DevicePixelRatio,
) -> (Vec<[f32; 2]>, Vec<[i32; 4]>) {
    let deltas: Vec<ScrollDelta> = scroll
        .iter()
        .enumerate()
        .map(|(slot, state)| ScrollDelta {
            slot: slot as u32,
            parent: state.parent,
            offset: state.offset,
            own_viewport: state.viewport,
            clean: true,
        })
        .collect();
    table_payload(&deltas, scale)
}

#[cfg(test)]
fn table_payload(
    deltas: &[ScrollDelta],
    scale: DevicePixelRatio,
) -> (Vec<[f32; 2]>, Vec<[i32; 4]>) {
    let mut table = ScrollTable::new();
    table.apply(deltas, scale);
    let mut offsets = Vec::with_capacity(deltas.len());
    let mut clip = Vec::with_capacity(deltas.len());
    table.to_payload(scale, &mut offsets);
    table.viewports_to_payload(scale, &mut clip);
    (offsets, clip)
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
    use std::time::Duration;

    use smol_str::SmolStr;

    use super::{
        PersistentPixels, PixelFrame, changed_pixels, compare_pixels, covering_size, pixel,
        render_offscreen_frame_payload, render_offscreen_scene,
    };
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, Vec2, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            canvas::Canvas,
            color::Color,
            geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
            primitive::Path,
            style::{PaintSpec, ShadowSpec, Shadows, StylePatch},
            style_builder::StyleBuilder,
        },
        test_support::{
            app::TestApp,
            record::FrameRecord,
            snapshot::{
                SnapshotCase, SnapshotImage, SnapshotScene, SnapshotTheme, Tolerance,
                compare as compare_snapshots, gpu_guard, mount as snapshot_mount,
            },
        },
        window::WindowOptions,
    };

    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const DAMAGE_PAD: u32 = 1;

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

    fn page_corner(app: &TestApp) -> LogicalRect {
        let window = app.app().window(app.window_id()).expect("窗口");
        let size = window.size();
        LogicalRect::new(
            px(size.width.value() - 40.0),
            px(size.height.value() - 40.0),
            px(20.0),
            px(20.0),
        )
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
    fn the_persistent_target_keeps_pixels_outside_a_narrow_damage_set() {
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

        let mut narrowed = removed.clone();
        narrowed.damage = vec![device_rect(&app, page_corner(&app))];
        let stale = replay_record(&app, &mut pixels, &narrowed);
        assert_incremental(&stale);
        assert_eq!(
            pixel_at(pixels_of(&stale), point_inside(box_bounds)),
            BLUE,
            "damage 未覆盖时旧像素必须残留在持久目标上（scissor 之外不重绘）"
        );
        assert!(
            compare_pixels(&baseline(&app), pixels_of(&stale), &[]).span > 128,
            "漏覆盖的帧必须与整帧基线明显不一致"
        );

        let healed = replay_record(&app, &mut pixels, &removed);
        assert_incremental(&healed);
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

    fn baseline_scrolled(app: &TestApp) -> SnapshotImage {
        app.read_pixels_with_painted_scroll(&scroll_slots(app))
            .expect("WARP / Metal / lavapipe 离屏读回")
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
        let diff = compare_pixels(&baseline_scrolled(&app), pixels_of(&scrolled_frame), &[]);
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
        let diff = compare_pixels(&baseline_scrolled(&app), pixels_of(&moved_frame), &[]);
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
            "层内容必须包含 screen-baked Canvas chunk"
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
            "层内容必须包含 screen-baked Geometry chunk"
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
        assert_eq!(
            pixel_at(&pixels_composite, (135, 120)),
            [255, 188, 188, 255],
            "外层 α=0.5 必须只施加一次（线性空间 50% 红 = sRGB 188）"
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
    fn a_popup_scale_on_a_screen_baked_canvas_stays_baked() {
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
                "screen-baked 节点必须回退逐图元烘焙"
            );
            assert!(published_layers(&app).is_empty(), "回退路径不得产层");
            baseline(&app)
        };
        let baked_off = render(false);
        let baked_on = render(true);
        assert_eq!(
            compare_pixels(&baked_off, &baked_on, &[]).span,
            0,
            "screen-baked 回退路径的像素必须与合成开关无关（现状一致）"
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

    #[test]
    fn the_scene_expand_submit_path_matches_the_painted_reference_for_scrolled_content() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let (viewport, handle) = mount_scrolled_viewport(&mut app);
        let window_id = app.window_id();
        {
            let tree = app
                .app_mut()
                .window_mut(window_id)
                .expect("窗口")
                .tree_mut();
            for row in 0..12u32 {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(10.0),
                        px(row as f32 * 90.0),
                        px(180.0),
                        px(60.0),
                    ))
                    .paint(if row % 2 == 0 { blue() } else { white() })
                    .build(tree, viewport)
                    .expect("滚动行");
            }
        }
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(240.0), px(1200.0)))
            .expect("内容尺寸");
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚动");
        let _ = drain(&mut app);
        let painted = baseline_scrolled(&app);
        let size = {
            let window = app.app().window(window_id).expect("窗口");
            covering_size(window).expect("可读回尺寸")
        };
        let expanded = render_offscreen_scene(
            app.app(),
            app.app().window(window_id).expect("窗口"),
            size,
            std::time::Instant::now(),
        )
        .expect("expand→submit 读回");
        assert_eq!(
            painted, expanded,
            "S-03：新 expand→submit 路径必须与 painted 参考逐字节一致（滚动+裁剪）"
        );
    }
    #[test]
    fn the_scene_expand_submit_path_matches_the_painted_reference_for_nested_scroll_bake() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let (outer, outer_handle) = mount_scrolled_viewport(&mut app);
        let inner = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(24.0))
                        .top(px(24.0))
                        .size(px(160.0), px(120.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, outer)
                .expect("内层滚动容器")
        };
        let inner_handle = app
            .app_mut()
            .make_scroll(window, inner, crate::interaction::ScrollConfig::default())
            .expect("内层滚动登记");
        app.app_mut()
            .set_scroll_content(&inner_handle, LogicalSize::new(px(160.0), px(800.0)))
            .expect("内层内容尺寸");
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            for row in 0..8u32 {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(8.0),
                        px(row as f32 * 70.0),
                        px(140.0),
                        px(50.0),
                    ))
                    .paint(if row % 2 == 0 {
                        red_fill()
                    } else {
                        green_fill()
                    })
                    .build(tree, inner)
                    .expect("内层行");
            }
            let clipped = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(12.0))
                        .top(px(40.0))
                        .size(px(130.0), px(60.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, inner)
                .expect("内层裁剪容器");
            for index in 0..3u32 {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(0.0),
                        px(index as f32 * 18.0),
                        px(120.0),
                        px(16.0),
                    ))
                    .paint(if index % 2 == 0 {
                        green_fill()
                    } else {
                        red_fill()
                    })
                    .build(tree, clipped)
                    .expect("裁剪行");
            }
        }
        app.app_mut()
            .scroll_to(&inner_handle, LogicalPoint::new(px(0.0), px(60.0)))
            .expect("内层滚动");
        app.app_mut()
            .scroll_to(&outer_handle, LogicalPoint::new(px(0.0), px(200.0)))
            .expect("外层滚动");
        let _ = drain(&mut app);
        let scene = app
            .app()
            .window(window)
            .expect("窗口")
            .pending_scene()
            .cloned()
            .expect("场景");
        let clipped_baked = scene
            .order()
            .iter()
            .filter_map(|id| scene.chunk(*id))
            .filter(|chunk| {
                scene
                    .palette()
                    .chain(chunk.chain)
                    .is_some_and(|chain| !chain.clip.is_none())
                    && chunk.bake != LogicalPoint::ZERO
            })
            .count();
        assert!(
            clipped_baked > 0,
            "嵌套滚动必须在 clip 链内产生非零 bake，否则测试没有覆盖带裁剪的 bake≠0"
        );
        let painted = baseline_scrolled(&app);
        let size = covering_size(app.app().window(window).expect("窗口")).expect("尺寸");
        let expanded = render_offscreen_scene(
            app.app(),
            app.app().window(window).expect("窗口"),
            size,
            std::time::Instant::now(),
        )
        .expect("expand→submit 读回");
        assert_eq!(
            painted, expanded,
            "S-03：嵌套滚动（bake≠0）新路径必须与 painted 参考逐字节一致"
        );
    }

    #[test]
    fn the_scene_expand_submit_path_matches_the_painted_reference_for_clipped_canvas() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let clip = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(120.0))
                        .top(px(90.0))
                        .size(px(120.0), px(90.0))
                        .overflow_hidden()
                        .build(),
                )
                .paint(white())
                .build(tree, root)
                .expect("裁剪容器")
        };
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let canvas = canvas_with_quad(
                LogicalRect::new(px(0.0), px(0.0), px(220.0), px(180.0)),
                LogicalRect::new(px(10.0), px(10.0), px(180.0), px(150.0)),
                Color::srgb(1.0, 0.0, 0.0, 1.0),
            );
            NodeBuilder::canvas(canvas)
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(220.0), px(180.0)))
                .build(tree, clip)
                .expect("裁剪画布");
        }
        let _ = drain(&mut app);
        let painted = baseline_scrolled(&app);
        let size = covering_size(app.app().window(window).expect("窗口")).expect("尺寸");
        let expanded = render_offscreen_scene(
            app.app(),
            app.app().window(window).expect("窗口"),
            size,
            std::time::Instant::now(),
        )
        .expect("expand→submit 读回");
        assert_eq!(
            painted, expanded,
            "S-03：裁剪 canvas 新路径必须与 painted 参考逐字节一致"
        );
    }

    #[test]
    fn the_scene_expand_submit_path_matches_the_painted_reference_for_a_shifted_popup() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let (id, _content, _panel) = panel_popup(&mut app, crate::popup::PopupAnimation::None);
        let _ = drain(&mut app);
        let anchor = LogicalRect::new(px(100.0), px(100.0), px(60.0), px(20.0));
        let settled = app.app().popup_rect(id).expect("rect").hit;
        assert!(
            settled.origin.x != anchor.origin.x || settled.origin.y != anchor.origin.y,
            "弹出面板必须相对 anchor 矩形偏移，否则测试没有覆盖 popup offset：settled={settled:?} anchor={anchor:?}"
        );
        let painted = baseline_scrolled(&app);
        let size = covering_size(app.app().window(window).expect("窗口")).expect("尺寸");
        let expanded = render_offscreen_scene(
            app.app(),
            app.app().window(window).expect("窗口"),
            size,
            std::time::Instant::now(),
        )
        .expect("expand→submit 读回");
        assert_eq!(
            painted, expanded,
            "S-03：popup 偏移新路径必须与 painted 参考逐字节一致"
        );
    }

    fn compare_tolerance(text_aa: bool) -> Tolerance {
        if text_aa {
            Tolerance {
                per_channel: 3,
                max_mismatch_ppm: 5_000,
            }
        } else {
            Tolerance {
                per_channel: 2,
                max_mismatch_ppm: 1_000,
            }
        }
    }

    fn compare_legacy_against_expand(
        name: &'static str,
        legacy: &SnapshotImage,
        expanded: &SnapshotImage,
        text_aa: bool,
    ) {
        let tolerance = compare_tolerance(text_aa);
        let diff = compare_snapshots(expanded, legacy, tolerance)
            .expect("pixel comparison needs matching images");
        let ppm = if diff.compared_pixels == 0 {
            0.0
        } else {
            f64::from(diff.mismatched_pixels) * 1_000_000.0 / f64::from(diff.compared_pixels)
        };
        println!(
            "PIXEL-COMPARE {name} max={} changed={} total={} ppm={ppm:.4} text_aa={text_aa}",
            diff.max_channel_diff, diff.mismatched_pixels, diff.compared_pixels
        );
        assert!(
            diff.max_channel_diff <= tolerance.per_channel,
            "{name}: max channel diff {} exceeds {}",
            diff.max_channel_diff,
            tolerance.per_channel
        );
        assert!(
            diff.mismatched_pixels <= tolerance.allowed_mismatches(diff.compared_pixels),
            "{name}: changed pixels {} exceeds allowed {} of {} (<= {:.2}%)",
            diff.mismatched_pixels,
            tolerance.allowed_mismatches(diff.compared_pixels),
            diff.compared_pixels,
            f64::from(tolerance.max_mismatch_ppm) / 10_000.0
        );
    }

    fn comparison_app(case: SnapshotCase) -> TestApp {
        let mut app = TestApp::with_options(WindowOptions {
            title: SmolStr::new_static("m1-08 pixel comparison"),
            size: case.size,
            ..WindowOptions::default()
        });
        app.set_dpr(case.scale);
        snapshot_mount(&mut app, case.scene, case.theme);
        let _ = drain(&mut app);
        app
    }

    fn painted_reference(app: &TestApp) -> SnapshotImage {
        app.read_pixels_with_painted_scroll(&scroll_slots(app))
            .expect("legacy painted reference readback")
    }

    fn expanded_reference(app: &TestApp, at: std::time::Instant) -> SnapshotImage {
        let window = app.app().window(app.window_id()).expect("窗口");
        let size = covering_size(window).expect("可读回尺寸");
        render_offscreen_scene(app.app(), window, size, at).expect("expand→submit readback")
    }

    #[test]
    fn m1_08_static_snapshot_scenes_match_between_painted_and_expand_paths() {
        let _guard = gpu_guard();
        for scene in [
            SnapshotScene::Shapes,
            SnapshotScene::Shadow,
            SnapshotScene::Gradient,
            SnapshotScene::Colors,
            SnapshotScene::Image,
            SnapshotScene::ColorEmoji,
            SnapshotScene::Clip,
            SnapshotScene::ClipSubpixel,
        ] {
            let case = SnapshotCase {
                scene,
                theme: SnapshotTheme::Light,
                size: scene.size(),
                scale: DevicePixelRatio::ONE,
            };
            let app = comparison_app(case);
            let legacy = painted_reference(&app);
            let expanded = expanded_reference(&app, std::time::Instant::now());
            compare_legacy_against_expand(scene.token(), &legacy, &expanded, false);
        }
    }

    #[test]
    fn m1_08_cjk_text_scenes_match_within_text_aa_tolerance() {
        let _guard = gpu_guard();
        for theme in [SnapshotTheme::Light, SnapshotTheme::Dark] {
            let case = SnapshotCase {
                scene: SnapshotScene::Text,
                theme,
                size: SnapshotScene::Text.size(),
                scale: DevicePixelRatio::ONE,
            };
            let app = comparison_app(case);
            let legacy = painted_reference(&app);
            let expanded = expanded_reference(&app, std::time::Instant::now());
            let name = if theme == SnapshotTheme::Light {
                "text_light"
            } else {
                "text_dark"
            };
            compare_legacy_against_expand(name, &legacy, &expanded, true);
        }
    }

    #[test]
    fn m1_08_scrolled_content_at_a_mid_offset_matches_between_paths() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let (viewport, handle) = mount_scrolled_viewport(&mut app);
        {
            let window = app.window_id();
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            for row in 0..12u32 {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(10.0),
                        px(row as f32 * 90.0),
                        px(180.0),
                        px(60.0),
                    ))
                    .paint(if row % 2 == 0 { blue() } else { white() })
                    .build(tree, viewport)
                    .expect("滚动行");
            }
        }
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(240.0), px(1200.0)))
            .expect("内容尺寸");
        app.app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(300.0)))
            .expect("滚动到中段");
        let _ = drain(&mut app);
        let legacy = painted_reference(&app);
        let expanded = expanded_reference(&app, std::time::Instant::now());
        compare_legacy_against_expand("scroll_mid", &legacy, &expanded, false);
    }

    #[test]
    fn m1_08_popup_pixels_match_between_paths() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let _ = panel_popup(&mut app, crate::popup::PopupAnimation::None);
        let _ = drain(&mut app);
        let legacy = painted_reference(&app);
        let expanded = expanded_reference(&app, std::time::Instant::now());
        compare_legacy_against_expand("popup", &legacy, &expanded, false);
    }

    #[test]
    fn m1_08_nested_clip_pixels_match_between_paths() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let outer = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let outer = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(20.0))
                        .top(px(18.0))
                        .size(px(220.0), px(140.0))
                        .overflow_hidden()
                        .build(),
                )
                .paint(white())
                .build(tree, tree.root())
                .expect("outer clip");
            let inner = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(30.0))
                        .top(px(20.0))
                        .size(px(140.0), px(90.0))
                        .overflow_hidden()
                        .build(),
                )
                .paint(blue())
                .build(tree, outer)
                .expect("inner clip");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(10.0), px(10.0), px(180.0), px(120.0)))
                .paint(red_fill())
                .build(tree, inner)
                .expect("clipped content");
            outer
        };
        let _ = outer;
        let _ = drain(&mut app);
        let legacy = painted_reference(&app);
        let expanded = expanded_reference(&app, std::time::Instant::now());
        compare_legacy_against_expand("nested_clip", &legacy, &expanded, false);
    }

    #[test]
    fn m1_08_canvas_geometry_pixels_match_between_paths() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let canvas = canvas_with_quad(
                LogicalRect::new(px(0.0), px(0.0), px(200.0), px(160.0)),
                LogicalRect::new(px(20.0), px(24.0), px(150.0), px(90.0)),
                Color::srgb(0.2, 0.8, 0.3, 1.0),
            );
            NodeBuilder::canvas(canvas)
                .layout_override(LogicalRect::new(px(20.0), px(18.0), px(200.0), px(160.0)))
                .build(tree, root)
                .expect("canvas geometry");
        }
        let _ = drain(&mut app);
        let legacy = painted_reference(&app);
        let expanded = expanded_reference(&app, std::time::Instant::now());
        compare_legacy_against_expand("canvas_geometry", &legacy, &expanded, false);
    }

    #[test]
    fn m1_08_dpr_variants_match_between_paths() {
        let _guard = gpu_guard();
        for scale in [1.0f32, 1.25, 2.0] {
            let dpr = DevicePixelRatio::new(scale).expect("dpr");
            for scene in [SnapshotScene::Shapes, SnapshotScene::Text] {
                let case = SnapshotCase {
                    scene,
                    theme: SnapshotTheme::Light,
                    size: scene.size(),
                    scale: dpr,
                };
                let app = comparison_app(case);
                let legacy = painted_reference(&app);
                let expanded = expanded_reference(&app, std::time::Instant::now());
                let text_aa = scene == SnapshotScene::Text;
                let label: &'static str = match (scale, text_aa) {
                    (1.0, false) => "dpr_1_0_shapes",
                    (1.25, false) => "dpr_1_25_shapes",
                    (_, false) => "dpr_2_0_shapes",
                    (1.0, true) => "dpr_1_0_text",
                    (1.25, true) => "dpr_1_25_text",
                    _ => "dpr_2_0_text",
                };
                compare_legacy_against_expand(label, &legacy, &expanded, text_aa);
            }
        }
    }

    #[test]
    fn m1_08_thirty_incremental_frames_match_between_paths() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = mount(
            &mut app,
            root,
            LogicalRect::new(px(10.0), px(10.0), px(80.0), px(60.0)),
            blue(),
        );
        let _ = drain(&mut app);
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_layout_override(
                node,
                Some(crate::layout::LayoutOverride::new(LogicalRect::new(
                    px(12.0),
                    px(11.0),
                    px(80.0),
                    px(60.0),
                ))),
            )
            .expect("预热移动");
        let _ = drain(&mut app);
        let mut moved = 0usize;
        for frame in 0..30u32 {
            let rect = LogicalRect::new(
                px(14.0 + f32::from(u16::try_from(frame).expect("frame fits u16")) * 2.0),
                px(12.0 + f32::from(u16::try_from(frame).expect("frame fits u16"))),
                px(80.0),
                px(60.0),
            );
            app.app_mut()
                .window_mut(window)
                .expect("窗口")
                .tree_mut()
                .set_layout_override(node, Some(crate::layout::LayoutOverride::new(rect)))
                .expect("移动节点");
            let record = drain(&mut app);
            assert!(
                !record.damage_full,
                "30 帧增量序列第 {frame} 帧必须是局部 damage 帧"
            );
            if !record.damage.is_empty() {
                moved += 1;
            }
            let legacy = painted_reference(&app);
            let expanded = expanded_reference(&app, std::time::Instant::now());
            compare_legacy_against_expand("thirty_frames", &legacy, &expanded, false);
        }
        assert_eq!(moved, 30, "30 帧都必须产生增量 damage");
    }

    #[test]
    fn m1_08_animation_midpoint_pixels_match_at_a_fixed_deadline() {
        let _guard = gpu_guard();
        let mut app = TestApp::new();
        backdrop(&mut app);
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = mount(
            &mut app,
            root,
            LogicalRect::new(px(20.0), px(20.0), px(120.0), px(80.0)),
            blue(),
        );
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(crate::test_support::recording_sink::recording_sink());
        let _ = drain(&mut app);
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(0.25),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            )
            .expect("动画");
        let mut start = None;
        let mut duration = None;
        for _ in 0..16 {
            let _ = drain(&mut app);
            if let Some((handoff_start, handoff_duration)) = app.app().handoff_deadline() {
                start = Some(handoff_start);
                duration = Some(handoff_duration);
                break;
            }
            app.advance(Duration::from_millis(16));
        }
        let start = start.expect("交棒必须建立");
        let duration = duration.expect("交棒曲线必须有期限");
        let mid = start + Duration::from_secs_f64(duration.as_secs_f64() / 2.0);
        let (legacy_header, legacy_payload) = app
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .legacy_full_motion_frame_at(mid)
            .expect("旧 composer 必须能在固定 deadline 产帧");
        let scene = app
            .app()
            .window(window)
            .expect("窗口")
            .pending_scene()
            .cloned()
            .expect("交棒帧必须发布 Scene");
        let expanded = crate::render::compose::expand_at(&scene, mid, mid).expect("expand_at");
        let size = covering_size(app.app().window(window).expect("窗口")).expect("可读回尺寸");
        let legacy_pixels =
            render_offscreen_frame_payload(app.app(), size, &legacy_payload, legacy_header.plan)
                .expect("旧 composer 帧读回");
        let expanded_pixels =
            render_offscreen_frame_payload(app.app(), size, &expanded.payload, expanded.plan)
                .expect("expand 帧读回");
        compare_legacy_against_expand(
            "animation_midpoint",
            &legacy_pixels,
            &expanded_pixels,
            false,
        );
    }
}
