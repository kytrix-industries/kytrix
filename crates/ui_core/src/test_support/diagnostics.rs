use std::fmt;

use smol_str::SmolStr;

use crate::{
    a11y::{A11yAction, A11yNodeId, A11yRole, A11yTreeSnapshot},
    app::App,
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, physical_px, px},
    node::{id::NodeId, signal::SignalId},
    paint::{
        canvas::Canvas,
        color::Color,
        instance::{FrameOp, GpuPrimitive},
        primitive::{Quad, QuadPaint},
    },
    test_support::{app::TestApp, record::FrameRecord},
    window::WindowId,
};

#[derive(Clone, Debug, PartialEq)]
pub struct FrameDump {
    pub frame_index: u32,
    pub viewport: DeviceRect,
    pub scale: f32,
    pub damage: Vec<DeviceRect>,
    pub instances: Vec<InstanceDump>,
    pub ops: Vec<OpDump>,
    pub clips: Vec<ClipDump>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstanceDump {
    pub kind: u32,
    pub atlas_page: u32,
    pub bounds: [f32; 4],
    pub rotation: [f32; 4],
    pub corner_radius: [f32; 4],
    pub color0: [f32; 4],
    pub color1: [f32; 4],
    pub params0: [f32; 4],
    pub clip_index: u32,
    pub uv: [f32; 4],
    pub clip_rect: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpDump {
    pub instances: Option<(u32, u32)>,
    pub glyph_runs: Option<(u32, u32)>,
    pub geometry: Option<u32>,
    pub clip_index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipDump {
    pub rect: [f32; 4],
    pub corner_radius: [f32; 4],
    pub kind: u32,
    pub parent: Option<u32>,
}

impl fmt::Display for FrameDump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "frame {} viewport {:.0},{:.0},{:.0},{:.0} scale {:.4}",
            self.frame_index,
            self.viewport.x0.value(),
            self.viewport.y0.value(),
            self.viewport.x1.value(),
            self.viewport.y1.value(),
            self.scale
        )?;
        writeln!(f, "damage {}", self.damage.len())?;
        for rect in &self.damage {
            writeln!(
                f,
                "  rect {},{},{},{}",
                rect.x0.value(),
                rect.y0.value(),
                rect.x1.value(),
                rect.y1.value()
            )?;
        }
        writeln!(f, "instances {}", self.instances.len())?;
        for (index, instance) in self.instances.iter().enumerate() {
            writeln!(
                f,
                "  inst {index} kind={} page={} bounds={:.4},{:.4},{:.4},{:.4} rotation={:.4},{:.4},{:.4},{:.4} clip={} uv={:.4},{:.4},{:.4},{:.4}",
                instance.kind,
                instance.atlas_page,
                instance.bounds[0],
                instance.bounds[1],
                instance.bounds[2],
                instance.bounds[3],
                instance.rotation[0],
                instance.rotation[1],
                instance.rotation[2],
                instance.rotation[3],
                instance.clip_index,
                instance.uv[0],
                instance.uv[1],
                instance.uv[2],
                instance.uv[3]
            )?;
        }
        writeln!(f, "ops {}", self.ops.len())?;
        for op in &self.ops {
            if let Some((start, len)) = op.instances {
                writeln!(f, "  op instances {start}..{}", start + len)?;
            } else if let Some(index) = op.geometry {
                writeln!(f, "  op geometry {index} clip={}", op.clip_index)?;
            }
        }
        writeln!(f, "clips {}", self.clips.len())?;
        for (index, clip) in self.clips.iter().enumerate() {
            writeln!(
                f,
                "  clip {index} rect={:.4},{:.4},{:.4},{:.4} r={:.4},{:.4},{:.4},{:.4} kind={} parent={}",
                clip.rect[0],
                clip.rect[1],
                clip.rect[2],
                clip.rect[3],
                clip.corner_radius[0],
                clip.corner_radius[1],
                clip.corner_radius[2],
                clip.corner_radius[3],
                clip.kind,
                clip.parent
                    .map_or_else(|| "none".to_string(), |parent| parent.to_string())
            )?;
        }
        Ok(())
    }
}

#[must_use]
pub fn frame_dump(app: &TestApp) -> FrameDump {
    let window = app
        .app()
        .window(app.window_id())
        .expect("TestApp's window must exist");
    let record = window.record();
    let viewport =
        window
            .device_pixel_ratio()
            .to_covering_device_rect(LogicalRect::from_origin_size(
                LogicalPoint::ZERO,
                window.size(),
            ));
    let mut dump = FrameDump {
        frame_index: record.map_or(0, |record| record.frame_index.get()),
        viewport,
        scale: window.device_pixel_ratio().factor(),
        damage: record.map_or_else(Vec::new, |record| record.damage.clone()),
        instances: Vec::new(),
        ops: Vec::new(),
        clips: Vec::new(),
    };
    let Some(scene) = window.pending_scene().cloned() else {
        return dump;
    };
    let sample_at = app.app().frame_sample_time();
    let expanded =
        crate::render::compose::expand_at(&scene, sample_at, sample_at).expect("frame_dump expand");
    let payload = &expanded.payload;
    let Some(palette) = payload.palette() else {
        return dump;
    };
    let primitives = payload.instance_primitives();
    for op in payload.ops() {
        let FrameOp::Instances { start, len, .. } = *op else {
            continue;
        };
        for index in start..start.saturating_add(len) {
            if let Some(instance) = primitives.get(index as usize) {
                let slot = instance.params1[1] as u32;
                let transform = palette.slot_transform(slot);
                let rotation = palette.slot_rotation(slot);
                dump.instances
                    .push(instance_dump(instance, transform, rotation));
            }
        }
    }
    dump.ops = payload.ops().iter().map(op_dump).collect();
    dump.clips = payload.clips().iter().map(clip_entry_dump).collect();
    dump
}

fn instance_dump(instance: &GpuPrimitive, transform: [f32; 4], rotation: [f32; 4]) -> InstanceDump {
    InstanceDump {
        kind: quantize(crate::paint::instance::encoded_kind(instance.params1[2]) as f32),
        atlas_page: quantize(crate::paint::instance::encoded_page(instance.params1[2]) as f32),
        bounds: transformed_rect(instance.bounds, transform, rotation),
        rotation,
        corner_radius: instance.corner_radius,
        color0: instance.color0,
        color1: instance.color1,
        params0: instance.params0,
        clip_index: quantize(instance.params1[0]),
        uv: instance.uv,
        clip_rect: transformed_rect(instance.clip_rect, transform, rotation),
    }
}

fn transformed_rect(rect: [f32; 4], transform: [f32; 4], rotation: [f32; 4]) -> [f32; 4] {
    let [translate_x, translate_y, scale_x, scale_y] = transform;
    let [cos, sin, pivot_x, pivot_y] = rotation;
    let corners = [
        (rect[0], rect[1]),
        (rect[0] + rect[2], rect[1]),
        (rect[0], rect[1] + rect[3]),
        (rect[0] + rect[2], rect[1] + rect[3]),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (x, y) in corners {
        let world_x = x * scale_x + translate_x;
        let world_y = y * scale_y + translate_y;
        let offset_x = world_x - pivot_x;
        let offset_y = world_y - pivot_y;
        let rotated_x = offset_x * cos - offset_y * sin + pivot_x;
        let rotated_y = offset_x * sin + offset_y * cos + pivot_y;
        min_x = min_x.min(rotated_x);
        min_y = min_y.min(rotated_y);
        max_x = max_x.max(rotated_x);
        max_y = max_y.max(rotated_y);
    }
    [min_x, min_y, max_x - min_x, max_y - min_y]
}

fn op_dump(op: &FrameOp) -> OpDump {
    match op {
        FrameOp::Instances { start, len, .. } => OpDump {
            instances: Some((*start, *len)),
            glyph_runs: None,
            geometry: None,
            clip_index: 0,
        },
        FrameOp::GlyphRun { run, quads, .. } => OpDump {
            instances: None,
            glyph_runs: Some((*run, *quads)),
            geometry: None,
            clip_index: 0,
        },
        FrameOp::Geometry {
            index, clip_index, ..
        } => OpDump {
            instances: None,
            glyph_runs: None,
            geometry: Some(*index),
            clip_index: *clip_index,
        },
    }
}

fn clip_entry_dump(entry: &crate::paint::instance::GpuClipEntry) -> ClipDump {
    let parent = entry.meta[0];
    ClipDump {
        rect: entry.rect,
        corner_radius: entry.corner_radius,
        kind: entry.meta[1],
        parent: (parent != 0).then_some(parent),
    }
}

fn quantize(value: f32) -> u32 {
    if value.is_finite() && value > 0.0 {
        value as u32
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerDump {
    pub effect: u32,
    pub scale: crate::math::Vec2,
    pub pivot: [f32; 2],
    pub composite: f32,
    pub target_origin: [i32; 2],
    pub target_size: [u32; 2],
    pub content: usize,
}

#[must_use]
pub fn layer_dump(app: &TestApp) -> Vec<LayerDump> {
    let window = app
        .app()
        .window(app.window_id())
        .expect("TestApp's window must exist");
    let tree = window.tree();
    let palette = tree.chains().palette_payload();
    tree.layers()
        .published()
        .iter()
        .map(|layer| LayerDump {
            effect: layer.effect.index(),
            scale: palette.transform_scale(layer.transform),
            pivot: layer.pivot,
            composite: layer.composite,
            target_origin: layer.target.physical_origin(),
            target_size: layer.target.physical_size(),
            content: layer.content.len(),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalSlotStats {
    pub slots: usize,
    pub live: usize,
    pub free: usize,
}

#[must_use]
pub fn signal_slot_stats(app: &App) -> SignalSlotStats {
    let (slots, live, free) = app.signal_slot_counts_for_test();
    SignalSlotStats { slots, live, free }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DependencyGraphDump {
    pub signals: Vec<SignalDump>,
    pub edges: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SignalDump {
    pub signal: SignalId,
    pub owners: Vec<DependencyOwnerDump>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DependencyOwnerDump {
    pub window: WindowId,
    pub node: NodeId,
    pub channel: crate::node::dependency::BindChannel,
}

#[must_use]
pub fn dependency_dump(app: &App) -> DependencyGraphDump {
    let dependents = app.dependency_graph().dependents();
    let mut signals: Vec<SignalDump> = dependents
        .iter()
        .map(|(signal, owners)| {
            let mut owners: Vec<DependencyOwnerDump> = owners
                .iter()
                .map(|owner| DependencyOwnerDump {
                    window: owner.window,
                    node: owner.node,
                    channel: owner.channel,
                })
                .collect();
            owners.sort_by_key(|owner| {
                (
                    owner.window.to_bits(),
                    owner.node.index(),
                    owner.node.generation(),
                    owner.channel.index(),
                )
            });
            SignalDump {
                signal: *signal,
                owners,
            }
        })
        .collect();
    signals.sort_by_key(|signal| signal.signal.index());
    let edges = signals
        .iter()
        .map(|signal| signal.owners.len() as u32)
        .sum();
    DependencyGraphDump { signals, edges }
}

impl fmt::Display for DependencyGraphDump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "dependency-graph signals={} edges={}",
            self.signals.len(),
            self.edges
        )?;
        for signal in &self.signals {
            writeln!(
                f,
                "  signal {} owners={}",
                signal.signal.index(),
                signal.owners.len()
            )?;
            for owner in &signal.owners {
                writeln!(
                    f,
                    "    node w{} n{} {}",
                    owner.window.to_bits(),
                    owner.node.index(),
                    match owner.channel {
                        crate::node::dependency::BindChannel::Style => "style",
                        crate::node::dependency::BindChannel::Text => "text",
                        crate::node::dependency::BindChannel::A11y => "a11y",
                        crate::node::dependency::BindChannel::Canvas => "canvas",
                    }
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct A11yTreeDump {
    pub full: bool,
    pub focus: A11yNodeId,
    pub diagnostics: usize,
    pub nodes: Vec<A11yNodeDump>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct A11yNodeDump {
    pub engine: NodeId,
    pub role: A11yRole,
    pub label: Option<SmolStr>,
    pub value: Option<SmolStr>,
    pub bounds: DeviceRect,
    pub hidden: bool,
    pub disabled: bool,
    pub actions: Vec<A11yAction>,
    pub children: Vec<A11yNodeId>,
}

#[must_use]
pub fn a11y_dump(snapshot: &A11yTreeSnapshot) -> A11yTreeDump {
    A11yTreeDump {
        full: snapshot.full,
        focus: snapshot.focus,
        diagnostics: snapshot.diagnostics,
        nodes: snapshot
            .nodes()
            .iter()
            .map(|node| A11yNodeDump {
                engine: node.engine,
                role: node.role,
                label: node.label.as_ref().map(|label| SmolStr::new(label.text())),
                value: node.value.clone(),
                bounds: node.bounds,
                hidden: node.hidden,
                disabled: node.disabled,
                actions: node.actions.clone(),
                children: node.children.clone(),
            })
            .collect(),
    }
}

impl fmt::Display for A11yTreeDump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "a11y full={} focus={} diagnostics={} nodes={}",
            self.full,
            self.focus.get(),
            self.diagnostics,
            self.nodes.len()
        )?;
        for node in &self.nodes {
            writeln!(
                f,
                "  node n{}.{} role={:?} hidden={} disabled={} bounds={},{},{},{} actions={} label={:?}",
                node.engine.index(),
                node.engine.generation(),
                node.role,
                node.hidden,
                node.disabled,
                node.bounds.x0.value(),
                node.bounds.y0.value(),
                node.bounds.x1.value(),
                node.bounds.y1.value(),
                node.actions.len(),
                node.label
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DamageOverlay {
    pub rects: Vec<DeviceRect>,
}

impl DamageOverlay {
    #[must_use]
    pub fn of(frame: &FrameRecord) -> Self {
        Self {
            rects: frame.damage.clone(),
        }
    }

    #[must_use]
    pub fn canvas(&self, scale: DevicePixelRatio) -> Canvas {
        let outline = scale.to_logical(physical_px(1.0));
        let mut union: Option<LogicalRect> = None;
        for rect in &self.rects {
            let bounds = scale.to_logical_rect(*rect).outset(outline);
            union = Some(match union {
                Some(current) => current.union(bounds),
                None => bounds,
            });
        }
        let union = union.unwrap_or_default();
        let origin = union.origin;
        let mut canvas = Canvas::new(LogicalRect::from_origin_size(
            LogicalPoint::ZERO,
            union.size,
        ));
        for rect in &self.rects {
            let bounds = scale
                .to_logical_rect(*rect)
                .translate(LogicalPoint::new(-origin.x, -origin.y));
            canvas.push_quad(Quad {
                bounds,
                corner_radius: [px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::from_rgba8([255, 0, 255, 32]),
                    border: None,
                },
            });
            let edges = [
                LogicalRect::new(bounds.origin.x, bounds.origin.y, bounds.size.width, outline),
                LogicalRect::new(
                    bounds.origin.x,
                    bounds.origin.y + bounds.size.height - outline,
                    bounds.size.width,
                    outline,
                ),
                LogicalRect::new(
                    bounds.origin.x,
                    bounds.origin.y,
                    outline,
                    bounds.size.height,
                ),
                LogicalRect::new(
                    bounds.origin.x + bounds.size.width - outline,
                    bounds.origin.y,
                    outline,
                    bounds.size.height,
                ),
            ];
            for edge in edges {
                canvas.push_quad(Quad {
                    bounds: edge,
                    corner_radius: [px(0.0); 4],
                    paint: QuadPaint::Solid {
                        fill: Color::from_rgba8([255, 0, 255, 255]),
                        border: None,
                    },
                });
            }
        }
        canvas
    }
}

#[cfg(target_os = "macos")]
#[must_use]
pub fn metal_gpu_core_generation() -> u64 {
    crate::render::macos::core::GpuCore::generation()
}

#[cfg(test)]
mod tests {
    use super::{
        A11yNodeDump, A11yTreeDump, DamageOverlay, DependencyGraphDump, FrameDump, InstanceDump,
        OpDump, a11y_dump, dependency_dump, frame_dump,
    };
    use crate::{
        a11y::{A11yAction, A11yNodeId, A11yRole},
        math::{DevicePixelRatio, DeviceRect, dp, px},
        node::builder::NodeBuilder,
        paint::{color::Color, style::PaintSpec},
        test_support::{app::TestApp, record::FrameRecord},
    };

    fn absolute_style(
        rect: crate::math::LogicalRect,
        clip: crate::paint::style::Clip,
    ) -> crate::paint::style::Style {
        let mut style = crate::paint::style_builder::StyleBuilder::new()
            .absolute()
            .left(rect.origin.x)
            .top(rect.origin.y)
            .size(rect.size.width, rect.size.height)
            .build();
        style.clip = clip;
        style
    }

    fn app_with_boxes(count: usize) -> TestApp {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        for index in 0..count {
            let _ = NodeBuilder::boxed()
                .layout_override(crate::math::LogicalRect::new(
                    px(index as f32 * 10.0),
                    px(0.0),
                    px(8.0),
                    px(8.0),
                ))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .id("box")
                .build(app.app_mut().window_mut(window).unwrap().tree_mut(), root)
                .expect("box");
        }
        let _ = app.drain().expect("frame");
        app
    }

    #[test]
    fn frame_dump_matches_the_committed_instances() {
        let app = app_with_boxes(3);
        let dump = frame_dump(&app);
        let record = app.frame_record();

        assert_eq!(dump.frame_index, record.frame_index.get());
        assert_eq!(dump.instances.len(), 3, "3 个 box 必须导出 3 个实例");
        assert_eq!(dump.damage, record.damage);
        assert!(dump.instances.iter().all(|instance| instance.kind == 0));
    }

    #[test]
    fn frame_dump_text_is_stable() {
        let app = app_with_boxes(2);
        let dump = frame_dump(&app);
        let first = dump.to_string();
        let second = dump.to_string();

        assert_eq!(first, second);
        assert!(first.starts_with("frame "), "{first}");
        assert!(first.contains("instances 2"), "{first}");
        assert!(
            first.contains("ops 1"),
            "相邻同 scroll/effect 的 Quad op 必须合并为一个 draw（P6b-1b）: {first}"
        );
        assert!(first.contains("clips 1"), "{first}");
        assert!(first.ends_with('\n'), "{first}");
    }

    #[test]
    fn frame_dump_reports_the_palette_rotation_and_transforms_bounds() {
        use std::time::Duration;

        use crate::interaction::{AnimationSpec, AnimationTarget, Easing};

        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(20.0))
                    .top(px(30.0))
                    .size(px(60.0), px(40.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(app.app_mut().window_mut(window).unwrap().tree_mut(), root)
            .expect("box");
        let _ = app.drain().expect("warm frame");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::tween(Duration::from_millis(100), Easing::Linear),
            )
            .expect("rotate");
        app.advance(Duration::from_millis(50));
        let _ = app.drain().expect("rotation frame");

        let dump = frame_dump(&app);
        assert_eq!(dump.instances.len(), 1, "一个着色 box 必须导出一个实例");
        let instance = dump.instances[0];
        let quarter = std::f32::consts::FRAC_PI_4;
        assert!(
            (instance.rotation[0] - quarter.cos()).abs() < 1e-3,
            "dump 必须带出调色板旋转 cos：{:?}",
            instance.rotation
        );
        assert!(
            (instance.rotation[1].abs() - quarter.sin()).abs() < 1e-3,
            "dump 必须带出调色板旋转 sin：{:?}",
            instance.rotation
        );
        let bounds = app.probe().bounds(node).expect("bounds");
        let center_x = bounds.origin.x.value() + bounds.size.width.value() / 2.0;
        let center_y = bounds.origin.y.value() + bounds.size.height.value() / 2.0;
        assert!(
            (instance.rotation[2] - center_x).abs() < 0.5
                && (instance.rotation[3] - center_y).abs() < 0.5,
            "旋转枢轴必须是节点盒中心的设备坐标：{:?} vs ({center_x},{center_y})",
            instance.rotation
        );
        let extent = 30.0 * quarter.cos() + 20.0 * quarter.sin();
        assert!(
            (instance.bounds[2] - extent * 2.0).abs() < 0.5
                && (instance.bounds[3] - extent * 2.0).abs() < 0.5,
            "45° 旋转后的包围盒必须覆盖扫掠范围：{:?}",
            instance.bounds
        );
        assert!(
            (instance.bounds[0] - (center_x - extent)).abs() < 0.5
                && (instance.bounds[1] - (center_y - extent)).abs() < 0.5,
            "包围盒原点必须按旋转后的 AABB 计算：{:?}",
            instance.bounds
        );
    }

    #[test]
    fn frame_dump_on_a_fresh_app_is_empty() {
        let app = TestApp::new();
        let dump = frame_dump(&app);

        assert_eq!(dump.frame_index, 0, "无提交帧 ⇒ 帧号 0");
        assert!(dump.damage.is_empty());
        assert!(dump.instances.is_empty());
        assert!(dump.clips.is_empty(), "无提交 Scene ⇒ 无 clip 表");
        assert!(dump.to_string().starts_with("frame 0 "));
    }

    #[test]
    fn frame_dump_exposes_the_clip_kind_and_the_snapped_rect() {
        use crate::paint::style::Clip;

        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        {
            let tree = app.app_mut().window_mut(window).unwrap().tree_mut();
            let container = NodeBuilder::boxed()
                .style(absolute_style(
                    crate::math::LogicalRect::new(px(8.25), px(4.5), px(40.5), px(20.25)),
                    Clip::Bounds,
                ))
                .build(tree, root)
                .expect("container");
            let _ = NodeBuilder::boxed()
                .layout_override(crate::math::LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(10.0),
                    px(10.0),
                ))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    shadows: crate::paint::style::Shadows::from(crate::paint::style::ShadowSpec {
                        offset: crate::math::LogicalPoint::new(px(0.0), px(0.0)),
                        blur: px(1.0),
                        spread: px(0.0),
                        color: Color::BLACK,
                    }),
                    ..PaintSpec::default()
                })
                .id("content")
                .build(tree, container)
                .expect("content");
            let rounded = NodeBuilder::boxed()
                .style(absolute_style(
                    crate::math::LogicalRect::new(px(8.0), px(4.0), px(40.0), px(20.0)),
                    Clip::Rounded([px(3.0); 4]),
                ))
                .build(tree, root)
                .expect("rounded clip");
            let _ = NodeBuilder::boxed()
                .layout_override(crate::math::LogicalRect::new(
                    px(1.0),
                    px(1.0),
                    px(10.0),
                    px(10.0),
                ))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .id("rounded.content")
                .build(tree, rounded)
                .expect("rounded content");
        }
        let _ = app.drain().expect("frame");

        let dump = frame_dump(&app);
        assert_eq!(dump.clips.len(), 3, "哨兵 + 矩形 + 圆角：{:?}", dump.clips);
        assert_eq!((dump.clips[0].kind, dump.clips[0].parent), (1, None));
        let rect_clip = dump.clips[1];
        assert_eq!(
            rect_clip.kind, 1,
            "矩形项的 meta.y（KYTRIX_CLIP_KIND_RECT）"
        );
        assert_eq!(rect_clip.parent, None, "矩形项是链根");
        assert_eq!(
            rect_clip.rect,
            [8.0, 5.0, 41.0, 20.0],
            "矩形项必须等于量化后的布局矩形（4.5→5 / 40.5→41 / 20.25→20）"
        );
        let rounded = dump.clips[2];
        assert_eq!(
            rounded.kind, 2,
            "圆角项的 meta.y（KYTRIX_CLIP_KIND_ROUNDED）"
        );
        assert_eq!(rounded.parent, None, "根层 clip 节点的圆角项没有父项");
        assert_eq!(
            rounded.rect,
            [8.0, 4.0, 40.0, 20.0],
            "圆角项矩形必须收紧到裁剪节点自己的布局盒"
        );
        assert!(dump.to_string().contains("kind=2"), "{dump}");
    }

    #[test]
    fn frame_dump_handles_an_idle_frame() {
        let mut app = app_with_boxes(1);
        let _ = app.drain().expect("idle frame");
        let dump = frame_dump(&app);
        assert!(!dump.instances.is_empty());
        assert_eq!(dump.frame_index, app.frame_record().frame_index.get());
    }

    #[test]
    fn op_dump_distinguishes_instances_glyph_runs_and_geometry() {
        let instances = OpDump {
            instances: Some((0, 5)),
            glyph_runs: None,
            geometry: None,
            clip_index: 0,
        };
        let runs = OpDump {
            instances: None,
            glyph_runs: Some((3, 7)),
            geometry: None,
            clip_index: 0,
        };
        let geometry = OpDump {
            instances: None,
            glyph_runs: None,
            geometry: Some(2),
            clip_index: 1,
        };
        assert_ne!(instances, geometry);
        assert_ne!(instances, runs);
        assert_ne!(runs, geometry);
        assert_eq!(instances.instances, Some((0, 5)));
        assert_eq!(runs.glyph_runs, Some((3, 7)));
        assert_eq!(geometry.geometry, Some(2));
    }

    #[test]
    fn dependency_dump_lists_bind_style_owners() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let signal = app.app_mut().signal(1u8);
        let _ = NodeBuilder::boxed()
            .layout_override(crate::math::LogicalRect::new(
                px(0.0),
                px(0.0),
                px(8.0),
                px(8.0),
            ))
            .bind_style(move |cx| crate::paint::style::StylePatch {
                opacity: Some(f32::from(*cx.read(&signal))),
                ..crate::paint::style::StylePatch::default()
            })
            .build(app.app_mut().window_mut(window).unwrap().tree_mut(), root)
            .expect("box");
        let _ = app.drain().expect("frame");

        let dump = dependency_dump(app.app());
        assert_eq!(dump.edges, 1, "{dump:?}");
        assert_eq!(dump.signals.len(), 1);
        assert_eq!(dump.signals[0].signal.index(), signal.id().index());
        assert_eq!(dump.signals[0].owners.len(), 1);
        assert_eq!(dump.signals[0].owners[0].window, window);
        assert_eq!(
            dump.signals[0].owners[0].channel,
            crate::node::dependency::BindChannel::Style
        );
        assert!(dump.to_string().contains("node w"));
        assert!(dump.to_string().contains("style"));
    }

    #[test]
    fn dependency_dump_is_deterministic() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        for index in 0..3 {
            let signal = app.app_mut().signal(index as u8);
            let _ = NodeBuilder::boxed()
                .layout_override(crate::math::LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(8.0),
                    px(8.0),
                ))
                .bind_style(move |cx| crate::paint::style::StylePatch {
                    opacity: Some(f32::from(*cx.read(&signal))),
                    ..crate::paint::style::StylePatch::default()
                })
                .id("box")
                .build(app.app_mut().window_mut(window).unwrap().tree_mut(), root)
                .expect("box");
        }
        let _ = app.drain().expect("frame");

        let first = dependency_dump(app.app());
        let second = dependency_dump(app.app());
        assert_eq!(first, second);
        assert_eq!(first.edges, 3);
    }

    #[test]
    fn a11y_dump_mirrors_the_snapshot() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let button = NodeBuilder::boxed()
            .layout_override(crate::math::LogicalRect::new(
                px(0.0),
                px(0.0),
                px(40.0),
                px(20.0),
            ))
            .on_click(crate::event::Action::custom("press"))
            .id("press")
            .build(app.app_mut().window_mut(window).unwrap().tree_mut(), root)
            .expect("button");
        let _ = app.drain().expect("frame");

        let snapshot = app.a11y().expect("a11y snapshot");
        let dump = a11y_dump(snapshot);
        assert!(dump.full);
        assert_eq!(dump.nodes.len(), snapshot.nodes().len());
        assert_eq!(dump.focus, snapshot.focus());
        let dumped = dump
            .nodes
            .iter()
            .find(|node| node.engine == button)
            .expect("button node");
        assert_eq!(dumped.role, A11yRole::Button);
        assert!(dumped.actions.contains(&A11yAction::Click));
        assert!(dump.to_string().starts_with("a11y full=true"));
    }

    #[test]
    fn damage_overlay_covers_every_rect() {
        let record = FrameRecord {
            frame_index: crate::window::FrameIndex::from_raw(1),
            rendered: true,
            frame: None,
            stats: crate::test_support::record::FrameStats::default(),
            damage: vec![
                DeviceRect::new(dp(10), dp(20), dp(30), dp(40)),
                DeviceRect::new(dp(0), dp(0), dp(4), dp(4)),
            ],
            damage_full: false,
            scanned_nodes: 0,
            dirty_nodes: Vec::new(),
            repainted: true,
            a11y_only: false,
            paint_log: crate::test_support::record::PaintLog::default(),
            a11y: None,
            presented_latency: None,
        };
        let overlay = DamageOverlay::of(&record);
        assert_eq!(overlay.rects, record.damage);

        let scale = DevicePixelRatio::new(2.0).expect("scale");
        let canvas = overlay.canvas(scale);
        assert_eq!(canvas.primitives().len(), overlay.rects.len() * 5);
        assert!(canvas.bounds().size.width > px(15.0));
        assert_eq!(
            canvas.bounds().origin,
            crate::math::LogicalPoint::ZERO,
            "DamageOverlay 的 Canvas 内部坐标必须是节点局部坐标（引擎负责加节点偏移）"
        );
        let Some(crate::paint::primitive::Primitive::Quad(first)) = canvas.primitives().first()
        else {
            panic!("第一个图元必须是 range 覆盖 quad");
        };
        assert_eq!(
            (first.bounds.origin.x, first.bounds.origin.y),
            (px(5.5), px(10.5)),
            "窗口坐标 (10,20)@2x 必须归一化为局部坐标（减去 union 原点）"
        );
    }

    #[test]
    fn dto_types_do_not_borrow() {
        fn assert_static<T: 'static>() {}
        assert_static::<FrameDump>();
        assert_static::<InstanceDump>();
        assert_static::<OpDump>();
        assert_static::<DependencyGraphDump>();
        assert_static::<A11yTreeDump>();
        assert_static::<A11yNodeDump>();
        assert_static::<DamageOverlay>();
        let _ = A11yNodeId::from_stable(1);
    }
}

#[cfg(test)]
mod behavior_gates {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use crate::{
        interaction::{AnimatedValue, AnimationSpec, AnimationTarget, Easing},
        math::{LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{color::Color, style::PaintSpec, style_builder::StyleBuilder},
        test_support::app::TestApp,
    };

    const TICK: Duration = Duration::from_millis(16);
    const TWEEN: Duration = Duration::from_millis(100);

    fn app_with_styled_box() -> (TestApp, NodeId) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(40.0), px(40.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("warm frame");
        (app, node)
    }

    fn pump_round(app: &mut TestApp) {
        app.app_mut().run_frame_hook_for_test();
        let _ = app.drain().expect("frame");
    }

    #[test]
    fn animation_advances_without_frame_hook_triggers_or_per_frame_sync() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let transient = app.app_mut().transient(0.0_f32);
        let hooks = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&hooks);
        app.app_mut().on_frame(move |_| {
            observed.set(observed.get() + 1);
        });
        pump_round(&mut app);
        let hooks_before = hooks.get();
        app.app_mut()
            .animate_values(
                window,
                AnimatedValue::Scalar {
                    target: transient,
                    to: 1.0,
                },
                &[],
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("animate");
        let mut seen_intermediate = false;
        for _ in 0..3 {
            app.advance(TICK);
            pump_round(&mut app);
            let value = *app.app().read_transient(&transient);
            seen_intermediate |= value > 0.0 && value < 1.0;
        }
        assert!(
            seen_intermediate,
            "两次 sync 之间动画必须出现过严格介于两端的中间态"
        );
        assert_eq!(
            hooks.get(),
            hooks_before,
            "动画帧不得触发应用级 frame hook（hook 不是动画驱动）"
        );
        app.advance(TWEEN);
        pump_round(&mut app);
        assert!(
            (*app.app().read_transient(&transient) - 1.0).abs() < 1e-6,
            "只靠引擎推帧必须收敛到终值"
        );
        assert!(!app.app().animations_running(window));
    }

    #[test]
    fn a_settled_animation_leaves_no_frame_requests_or_dirty_paint() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let transient = app.app_mut().transient(0.0_f32);
        app.app_mut()
            .animate_values(
                window,
                AnimatedValue::Scalar {
                    target: transient,
                    to: 1.0,
                },
                &[],
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("animate");
        app.advance(TWEEN * 2);
        pump_round(&mut app);
        assert!(!app.app().animations_running(window), "动画必须自然结束");
        for _ in 0..3 {
            app.advance(TICK);
            pump_round(&mut app);
        }
        let requests = app.app().frame_requests();
        let hooks = app.app().frame_hook_invocations();
        let frames = app.app().window(window).expect("window").frame_index();
        for _ in 0..8 {
            app.advance(TICK * 4);
            pump_round(&mut app);
            assert!(!app.frame_record().rendered, "稳态不得再产生脏绘制帧");
        }
        assert_eq!(app.app().frame_requests(), requests, "稳态不得请求帧");
        assert_eq!(
            app.app().frame_hook_invocations(),
            hooks,
            "稳态不得再触发应用 frame hook"
        );
        assert_eq!(
            app.app().window(window).expect("window").frame_index(),
            frames,
            "稳态不得再提交帧"
        );
    }

    #[test]
    fn an_idle_window_submits_zero_frames_over_simulated_seconds() {
        let (mut app, _node) = app_with_styled_box();
        let window = app.window_id();
        let requests = app.app().frame_requests();
        let hooks = app.app().frame_hook_invocations();
        let frames = app.app().window(window).expect("window").frame_index();
        for _ in 0..125 {
            app.advance(TICK);
            app.app_mut().run_frame_hook_for_test();
            let record = app.drain().expect("idle frame");
            assert!(!record.rendered, "空闲窗口不得出帧");
        }
        assert_eq!(
            app.app().window(window).expect("window").frame_index(),
            frames,
            "2 秒模拟空闲必须提交零帧（I1/I3）"
        );
        assert_eq!(app.app().frame_requests(), requests, "空闲不得请求帧");
        assert_eq!(
            app.app().frame_hook_invocations(),
            hooks,
            "空闲不得触发 hook"
        );
    }

    #[test]
    fn the_headless_drain_path_bypasses_begin_frame_tokens_by_design() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let transient = app.app_mut().transient(0.0_f32);
        let clock = app
            .app()
            .window(window)
            .expect("window")
            .frame_clock()
            .counters();
        assert_eq!(clock.produced, 0, "headless 起始不得有 BeginFrame token");
        app.app_mut()
            .animate_values(
                window,
                AnimatedValue::Scalar {
                    target: transient,
                    to: 1.0,
                },
                &[],
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("animate");
        for _ in 0..8 {
            app.advance(TICK);
            let _ = app.drain().expect("animation frame");
        }
        let committed = app.app().window(window).expect("window").frame_index();
        let clock = app
            .app()
            .window(window)
            .expect("window")
            .frame_clock()
            .counters();
        assert!(
            committed.get() > 0,
            "headless drain 必须真实提交动画帧（{committed:?}）"
        );
        assert_eq!(
            clock.produced, 0,
            "headless pump 直接调用 App::frame，不经过合成器时钟，BeginFrame token 必须为零"
        );
        assert_eq!(clock.taken, 0, "没有 token 可被消费");
        assert_eq!(
            clock.superseded, 0,
            "headless 路径不存在 token 替换（该断言记录设计边界，而非缺陷）"
        );
    }

    fn in_flight_layout_width(app: &TestApp, node: NodeId) -> crate::math::LogicalPx {
        app.probe().bounds(node).expect("bounds").size.width
    }

    #[test]
    fn a_resize_during_a_layout_animation_keeps_the_engine_target() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        app.app_mut()
            .animate_layout(
                window,
                node,
                AnimationTarget::Width(px(120.0)),
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("animate_layout");
        app.advance(TICK * 2);
        let _ = app.drain().expect("mid frame");
        let mid = in_flight_layout_width(&app, node);
        assert!(
            mid > px(40.0) && mid < px(120.0),
            "动画过程中宽度必须严格介于两端：{mid:?}"
        );
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .set_size(LogicalSize::new(px(320.0), px(240.0)));
        app.advance(TICK);
        let _ = app.drain().expect("resize frame");
        let after_resize = in_flight_layout_width(&app, node);
        assert!(
            app.app().animations_running(window),
            "resize 不得取消动画槽（布局变化必须由引擎继续推帧）"
        );
        assert!(
            after_resize >= mid,
            "resize 帧宽度不得回退：{mid:?} -> {after_resize:?}"
        );
        assert!(
            after_resize < px(120.0),
            "resize 帧宽度不得瞬间吸附到目标：{after_resize:?}"
        );
        app.advance(TICK);
        let _ = app.drain().expect("post-resize frame");
        let continuing = in_flight_layout_width(&app, node);
        assert!(
            continuing > after_resize && continuing < px(120.0),
            "resize 后动画必须继续插值到原目标：{after_resize:?} -> {continuing:?}"
        );
        assert!(
            app.app().animations_running(window),
            "resize 后原动画槽必须仍在运行"
        );
        app.app_mut()
            .animate_layout(
                window,
                node,
                AnimationTarget::Width(px(90.0)),
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("redirect after resize");
        app.advance(TWEEN * 2);
        let _ = app.drain().expect("settle frame");
        let settled = in_flight_layout_width(&app, node);
        assert!(
            (settled.value() - 90.0).abs() < 0.5,
            "resize 后重定向必须在新布局下收敛到新目标：{settled:?}"
        );
        assert!(
            !app.app().animations_running(window),
            "resize 重定向后动画必须正常结束"
        );
    }

    #[test]
    fn a_cancelled_layout_animation_fails_the_resize_gate_predicate() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        let id = app
            .app_mut()
            .animate_layout(
                window,
                node,
                AnimationTarget::Width(px(120.0)),
                AnimationSpec::tween(TWEEN, Easing::Linear),
            )
            .expect("animate_layout");
        app.advance(TICK * 2);
        let _ = app.drain().expect("mid frame");
        let mid = in_flight_layout_width(&app, node);
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .set_size(LogicalSize::new(px(320.0), px(240.0)));
        app.advance(TICK);
        let _ = app.drain().expect("resize frame");
        assert!(app.app_mut().cancel_animation(&id), "取消在飞动画必须成功");
        app.advance(TICK);
        let _ = app.drain().expect("cancelled frame");
        let width = in_flight_layout_width(&app, node);
        let running = app.app().animations_running(window);
        assert!(
            !(running && width > mid && width < px(120.0)),
            "若 resize 取消了动画，闸门谓词（仍在运行且严格介于两端）必须为假：{width:?} running={running}"
        );
    }
}
