#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");
mod common;
use std::{cell::RefCell, hint::black_box, rc::Rc, time::Instant};

use common::{
    alloc,
    fixture::{Fixture, VIEWPORT, mount_boxes, runtime},
    harness::{
        FrameMetrics, Meter, Reporter, Samples, capture_profile, format_profile, nanos,
        profile_metrics, window_profile,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    interaction::{
        AnimationSpec, AnimationTarget, Easing, ScrollConfig, VirtualList, VirtualListConfig,
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Quad, QuadPaint},
        style::{Clip, PaintSpec, StylePatch},
        style_builder::StyleBuilder,
    },
    perf::profile::{FrameClass, FrameProfile},
    popup::{
        Anchor, FocusPolicy, InitialFocus, PlacementSpec, PopupAnimation, PopupSpec, PopupTier,
        RestoreFocus, ScrimSpec,
    },
    text::{FontStack, TextStylePatch, TextWrap},
};
#[global_allocator]
static ALLOCATOR: alloc::BenchAllocator = alloc::BenchAllocator::new();
const WIDE: LogicalSize = LogicalSize::new(px(1280.0), px(960.0));

fn timed_frame(
    fixture: &mut Fixture,
    mut work: impl FnMut(&mut Fixture),
) -> (Samples, FrameMetrics) {
    let samples = Meter::new().measure(|| {
        work(fixture);
        fixture.frame();
    });
    let metrics = profile_metrics(fixture);
    (samples, metrics)
}
fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}
fn rect(x: f32, y: f32, width: f32, height: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(width), px(height))
}
fn text_style(size: f32) -> TextStylePatch {
    TextStylePatch::new(px(size)).with_wrap(TextWrap::NoWrap)
}
fn painted(fixture: &mut Fixture, parent: NodeId, frame: LogicalRect, fill: Color) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(frame)
        .paint(PaintSpec {
            background: fill,
            ..PaintSpec::default()
        })
        .build(fixture.tree_mut(), parent)
        .expect("painted node")
}
fn container(
    fixture: &mut Fixture,
    parent: NodeId,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    fill: Color,
) -> NodeId {
    let style = StyleBuilder::new()
        .absolute()
        .left(px(x))
        .top(px(y))
        .size(px(width), px(height))
        .build();
    NodeBuilder::boxed()
        .style(style)
        .paint(PaintSpec {
            background: fill,
            ..PaintSpec::default()
        })
        .build(fixture.tree_mut(), parent)
        .expect("container node")
}
fn mount_grid(
    fixture: &mut Fixture,
    parent: NodeId,
    count: usize,
    columns: usize,
    cell: (f32, f32),
    fill: Color,
) -> Vec<NodeId> {
    let mut nodes = Vec::with_capacity(count);
    let tree = fixture.tree_mut();
    for index in 0..count {
        let x = (index % columns) as f32 * cell.0;
        let y = (index / columns) as f32 * cell.1;
        nodes.push(
            NodeBuilder::boxed()
                .layout_override(rect(x, y, cell.0, cell.1))
                .paint(PaintSpec {
                    background: fill,
                    ..PaintSpec::default()
                })
                .build(tree, parent)
                .expect("grid cell"),
        );
    }
    nodes
}
fn mount_bound_boxes(fixture: &mut Fixture, count: usize) -> Signal<u8> {
    let value = fixture.app.signal(0u8);
    let root = fixture.root();
    let tree = fixture.tree_mut();
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 32.0;
        let source = value;
        NodeBuilder::boxed()
            .layout_override(rect(x, y, 90.0, 28.0))
            .bind_style(move |cx| {
                let level = *cx.read(&source);
                StylePatch {
                    background: Some(color([level, 0x40, 0x80, 0xFF])),
                    ..StylePatch::default()
                }
            })
            .build(tree, root)
            .expect("bound box");
    }
    value
}
fn mount_text_grid(
    fixture: &mut Fixture,
    parent: NodeId,
    rows: usize,
    columns: usize,
    font_size: f32,
) -> Signal<SmolStr> {
    let value = fixture.app.signal(SmolStr::new_static("frame a"));
    let style = text_style(font_size);
    let tree = fixture.tree_mut();
    for row in 0..rows {
        for column in 0..columns {
            let source = value;
            let cell = format_smolstr!("{row},{column}");
            let initial = format_smolstr!("{cell} frame a");
            NodeBuilder::text(initial, style.clone())
                .layout_override(rect(column as f32 * 96.0, row as f32 * 16.0, 94.0, 14.0))
                .bind_text(move |cx| format_smolstr!("{cell} {}", *cx.read(&source)))
                .build(tree, parent)
                .expect("text cell");
        }
    }
    value
}
fn mount_text_band(
    fixture: &mut Fixture,
    parent: NodeId,
    count: usize,
    unique: bool,
    font_size: f32,
    band: &'static str,
) -> Signal<SmolStr> {
    let value = fixture.app.signal(SmolStr::new_static(band));
    let style = text_style(font_size);
    let tree = fixture.tree_mut();
    for index in 0..count {
        let source = value;
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 16.0;
        let initial = if unique {
            format_smolstr!("row {index} item")
        } else {
            SmolStr::new_static(band)
        };
        let builder =
            NodeBuilder::text(initial, style.clone()).layout_override(rect(x, y, 94.0, 14.0));
        let builder = if unique {
            builder.bind_text(move |cx| format_smolstr!("row {index} {}", *cx.read(&source)))
        } else {
            builder.bind_text(move |cx| (*cx.read(&source)).clone())
        };
        builder.build(tree, parent).expect("text band cell");
    }
    value
}
fn mount_dense_table(
    fixture: &mut Fixture,
    parent: NodeId,
    rows: usize,
    columns: usize,
) -> Signal<SmolStr> {
    let value = fixture.app.signal(SmolStr::new_static("cell"));
    let style = text_style(9.0);
    let tree = fixture.tree_mut();
    for row in 0..rows {
        for column in 0..columns {
            let source = value;
            let x = column as f32 * 96.0;
            let y = row as f32 * 3.0;
            NodeBuilder::text(format_smolstr!("r{row}c{column}"), style.clone())
                .layout_override(rect(x, y, 94.0, 3.0))
                .bind_text(move |cx| format_smolstr!("{} x", *cx.read(&source)))
                .build(tree, parent)
                .expect("table cell");
        }
    }
    value
}
fn mount_scroll_rows(
    fixture: &mut Fixture,
    parent: NodeId,
    rows: usize,
    row_height: f32,
    viewport: LogicalSize,
) -> (NodeId, ui_core::interaction::ScrollHandle) {
    let mut style = StyleBuilder::new()
        .size(viewport.width, viewport.height)
        .build();
    style.clip = Clip::Bounds;
    let container = NodeBuilder::boxed()
        .style(style)
        .build(fixture.tree_mut(), parent)
        .expect("scroll container");
    let tree = fixture.tree_mut();
    for index in 0..rows {
        NodeBuilder::boxed()
            .layout_override(rect(
                0.0,
                index as f32 * row_height,
                viewport.width.value(),
                row_height - 1.0,
            ))
            .paint(PaintSpec {
                background: color([0x28, 0x2C, 0x34, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, container)
            .expect("scroll row");
    }
    let scroll = fixture
        .app
        .make_scroll(fixture.window, container, ScrollConfig::default())
        .expect("scroll");
    fixture
        .app
        .set_scroll_content(
            &scroll,
            LogicalSize::new(viewport.width, px(rows as f32 * row_height)),
        )
        .expect("scroll content");
    (container, scroll)
}
fn mount_virtual_list(
    fixture: &mut Fixture,
    parent: NodeId,
    size: LogicalSize,
    count: usize,
    extent: f32,
    extents: Option<Vec<f32>>,
) -> VirtualList {
    let mut style = StyleBuilder::new()
        .size(size.width, size.height)
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let container = NodeBuilder::boxed()
        .style(style)
        .build(fixture.tree_mut(), parent)
        .expect("virtual container");
    let extents = extents.map(|values| {
        values
            .into_iter()
            .map(px)
            .collect::<Vec<_>>()
            .into_boxed_slice()
    });
    let list = fixture
        .app
        .make_virtual_list(
            fixture.window,
            container,
            VirtualListConfig {
                extent: px(extent),
                extents,
                overscan: 2,
                content_width: None,
            },
        )
        .expect("virtual list");
    fixture
        .app
        .set_virtual_items(&list, count, |index| {
            NodeBuilder::boxed()
                .paint(PaintSpec {
                    background: color([0x30, u8::try_from(index % 200).unwrap_or(0), 0x50, 0xFF]),
                    ..PaintSpec::default()
                })
                .id(format_smolstr!("item{index}"))
        })
        .expect("virtual items");
    list
}
fn open_popup(
    fixture: &mut Fixture,
    spec: PopupSpec,
    rows: usize,
    per_row: usize,
    size: LogicalSize,
) {
    let window = fixture.window;
    let app = &mut fixture.app;
    app.open_popup(
        window,
        spec,
        move |app, window, node| {
            let tree = app.window_mut(window).expect("window").tree_mut();
            let panel = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .relative()
                        .size(size.width, size.height)
                        .build(),
                )
                .paint(PaintSpec {
                    background: color([0x1E, 0x22, 0x2A, 0xFF]),
                    corner_radius: [px(6.0); 4],
                    ..PaintSpec::default()
                })
                .build(tree, node)?;
            for row in 0..rows {
                for slot in 0..per_row {
                    let x = (slot % 5) as f32 * 64.0;
                    let y = row as f32 * 10.0;
                    if slot % 2 == 0 {
                        NodeBuilder::text(format_smolstr!("r{row}c{slot}"), text_style(9.0))
                            .layout_override(rect(x, y, 60.0, 9.0))
                            .build(tree, panel)?;
                    } else {
                        NodeBuilder::boxed()
                            .layout_override(rect(x, y, 24.0, 9.0))
                            .paint(PaintSpec {
                                background: color([
                                    u8::try_from(row % 180).unwrap_or(0),
                                    0x60,
                                    0x90,
                                    0xFF,
                                ]),
                                ..PaintSpec::default()
                            })
                            .build(tree, panel)?;
                    }
                }
            }
            Ok(())
        },
        None,
    )
    .expect("open popup");
}
fn fade_scale_spec(anchor: LogicalRect) -> PopupSpec {
    let mut spec = PopupSpec::new(Anchor::WindowRect(anchor), PlacementSpec::default());
    spec.animation = PopupAnimation::FadeScale;
    spec.focus = FocusPolicy::None;
    spec
}
fn dialog_spec(anchor: LogicalRect) -> PopupSpec {
    let mut spec = PopupSpec::new(Anchor::WindowRect(anchor), PlacementSpec::default());
    spec.animation = PopupAnimation::FadeScale;
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Opener,
        initial: InitialFocus::Container,
    };
    spec.scrim = Some(ScrimSpec {
        density: 0.5,
        ..ScrimSpec::default()
    });
    spec
}
fn e1_single_color(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut levels = Vec::new();
    for count in [1_000usize, 10_000, 50_000] {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let root = fixture.root();
        let _ = mount_boxes(&mut fixture, count);
        let value = fixture.app.signal(0u8);
        let source = value;
        let _ = NodeBuilder::boxed()
            .layout_override(rect(4.0, 4.0, 72.0, 22.0))
            .bind_style(move |cx| {
                let level = *cx.read(&source);
                StylePatch {
                    background: Some(color([level, 0x40, 0x80, 0xFF])),
                    ..StylePatch::default()
                }
            })
            .build(fixture.tree_mut(), root)
            .expect("bound node");
        fixture.frames(8);
        let mut toggle = 0u8;
        let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
            toggle = toggle.wrapping_add(1);
            fixture.app.write(&value, toggle);
            black_box(toggle);
        });
        let note = format!(
            "write+frame；profile/metrics 取被计时最后一帧（与计时窗口同一帧）; {}",
            capture_profile(&fixture)
        );
        levels.push((count, samples, metrics, note));
    }
    let first = levels[0].1.summary().p50_ns as f64;
    let last = levels[2].1.summary().p50_ns as f64;
    let slope = (last - first) / 49_000.0;
    for (index, (count, samples, metrics, note)) in levels.iter().enumerate() {
        let note = if index == 2 {
            format!("{note}; slope(1k->50k)={slope:.4}ns/node")
        } else {
            note.clone()
        };
        reporter.add_frame(
            &format!("E1_single_color_{}k", count / 1_000),
            samples,
            *metrics,
            &note,
        );
    }
}
fn e2b_bulk_style_fanout(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let value = mount_bound_boxes(&mut fixture, 10_000);
    fixture.frames(2);
    let mut level = 0u8;
    let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
        level = level.wrapping_add(1);
        fixture.tag_bulk();
        fixture.app.write(&value, level);
        black_box(level);
    });
    reporter.add_frame(
        "E2b_bulk_style_fanout_10k",
        &samples,
        metrics,
        &format!(
            "10k 节点统一样式绑定改值 ⇒ 10k 样式扇出 + 真全量脏（Bulk tag）；本行不等于设计 E2：设计 E2 的口径是 set_size 全量重绘（criterion frame_full_10k，1.51ms），本行是样式绑定扇出成本，两者不可直接比较；设计 E2 口径见 E2_criterion_style_10k; {}",
            capture_profile(&fixture)
        ),
    );
}
fn e14_design_shape(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    const TREE_NODES: usize = 10_000;
    const CONSUMERS: usize = 800;
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = fixture.app.signal(0u8);
    let source = value;
    let style = StyleBuilder::new()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size(VIEWPORT.width, VIEWPORT.height)
        .build();
    let container = NodeBuilder::boxed()
        .style(style)
        .bind_style(move |cx| {
            let level = *cx.read(&source);
            StylePatch {
                foreground: Some(color([level, 0xC0, 0x40, 0xFF])),
                ..StylePatch::default()
            }
        })
        .build(fixture.tree_mut(), root)
        .expect("design foreground container");
    {
        let tree = fixture.tree_mut();
        for index in 0..TREE_NODES {
            let x = (index % 8) as f32 * 96.0;
            let y = (index / 8) as f32 * 12.0;
            let builder = if index < CONSUMERS {
                NodeBuilder::text(SmolStr::new_static("consumer"), text_style(9.0))
            } else {
                NodeBuilder::boxed()
            };
            builder
                .layout_override(rect(x, y, 94.0, 11.0))
                .build(tree, container)
                .expect("design node");
        }
    }
    fixture.frames(2);
    let mut toggle = 0u8;
    let mut frames = Samples::with_capacity(48);
    let mut resolve = Samples::with_capacity(48);
    let mut sampled_profile = String::new();
    for index in 0..48usize {
        toggle = toggle.wrapping_add(1);
        fixture.app.write(&value, toggle);
        let started = Instant::now();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            frames.add_ns(elapsed);
            if let Some(profile) = window_profile(&fixture) {
                resolve.add_ns(profile.styles_ns);
                if sampled_profile.is_empty() {
                    sampled_profile = format_profile(&profile);
                }
            }
        }
        black_box(toggle);
    }
    let stats = fixture.app.last_style_resolve(fixture.window);
    reporter.add_frame(
        "E14_design_foreground_10k_800",
        &frames,
        profile_metrics(&fixture),
        &format!(
            "设计形状：10k 树 / {CONSUMERS} 个文本消费者，容器 foreground 绑定改值（真传播）。整帧 = write+resolve+文本发射+encode；resolve 段见 E14_design_resolve_10k_800 与 SCENE styles_ns；last_style_resolve={stats:?}; {sampled_profile}"
        ),
    );
    reporter.add_frame(
        "E14_design_resolve_10k_800",
        &resolve,
        FrameMetrics::default(),
        "设计形状的 resolve 段逐帧采样（FrameProfile.styles_ns = refresh_styles + inherit::resolve；n=40，丢弃 8 个 warmup 帧）；只记录，不设门禁",
    );
}
fn e2c_bound_foreground_flip(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    for count in [1_000usize, 10_000] {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let value = fixture.app.signal(0u8);
        let root = fixture.root();
        {
            let tree = fixture.tree_mut();
            for index in 0..count {
                let source = value;
                let x = (index % 16) as f32 * 50.0;
                let y = (index / 16) as f32 * 10.0;
                NodeBuilder::boxed()
                    .layout_override(rect(x, y, 48.0, 9.0))
                    .bind_style(move |cx| {
                        let level = *cx.read(&source);
                        StylePatch {
                            foreground: Some(color([level, 0xC0, 0x40, 0xFF])),
                            ..StylePatch::default()
                        }
                    })
                    .build(tree, root)
                    .expect("bound foreground node");
            }
        }
        fixture.frames(2);
        let mut level = 0u8;
        let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
            level = level.wrapping_add(1);
            fixture.tag_bulk();
            fixture.app.write(&value, level);
            black_box(level);
        });
        reporter.add_frame(
            &format!("E2c_bound_foreground_{count}"),
            &samples,
            metrics,
            &format!(
                "{count} 个节点绑定 foreground 改值 ⇒ {count} 次 style write（note_write 稠密 epoch 去重 O(1)；旧实现为线性扫描 O(n²)）；整帧口径；{}",
                capture_profile(&fixture)
            ),
        );
    }
}
fn e2_criterion_style_10k(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut fixture, 10_000);
    fixture.frames(2);
    let sizes = [VIEWPORT, LogicalSize::new(px(801.0), px(601.0))];
    let mut toggle = 0usize;
    let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
        toggle += 1;
        fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .set_size(sizes[toggle % 2]);
        fixture.tag_bulk();
        black_box(toggle);
    });
    reporter.add_frame(
        "E2_criterion_style_10k",
        &samples,
        metrics,
        &format!(
            "与 criterion frame_full_10k 同源：10k 普通 box + set_size 800x600<->801x601 触发全量重绘（criterion 的 setup=新建 App+mount 10k 不计时，本行复用一个 fixture，两边都只计 set_size+frame）；Bulk tag 按设计 §4.5 的批量帧口径；{}",
            capture_profile(&fixture)
        ),
    );
}
fn e3_resize(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    for count in [2_000usize, 10_000] {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let _ = mount_boxes(&mut fixture, count);
        fixture.frames(2);
        let sizes = [VIEWPORT, LogicalSize::new(px(801.0), px(601.0))];
        let mut toggle = 0usize;
        let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
            toggle += 1;
            fixture
                .app
                .window_mut(fixture.window)
                .expect("window")
                .set_size(sizes[toggle % 2]);
            fixture.tag_bulk();
            black_box(toggle);
        });
        reporter.add_frame(
            &format!("E3_resize_{}k", count / 1_000),
            &samples,
            metrics,
            &format!(
                "800x600<->801x601；profile/metrics 取被计时最后一帧; {}",
                capture_profile(&fixture)
            ),
        );
    }
}
#[cfg(feature = "perf-probe")]
fn e4a_dpr(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut fixture, 2_000);
    fixture.frames(2);
    let dprs = [
        ui_core::math::DevicePixelRatio::ONE,
        ui_core::math::DevicePixelRatio::new(1.5).expect("dpr"),
    ];
    let mut toggle = 0usize;
    let (samples, metrics) = timed_frame(&mut fixture, |fixture| {
        toggle += 1;
        fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .set_device_pixel_ratio(dprs[toggle % 2]);
        fixture.tag_bulk();
        black_box(toggle);
    });
    reporter.add_frame(
        "E4a_dpr_1.0_1.5_2k",
        &samples,
        metrics,
        &format!(
            "DPR 1.0<->1.5；profile/metrics 取被计时最后一帧; {}",
            capture_profile(&fixture)
        ),
    );
}
fn mount_a11y_boxes(fixture: &mut Fixture, count: usize) -> Vec<NodeId> {
    let root = fixture.root();
    let tree = fixture.tree_mut();
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 32.0;
        nodes.push(
            NodeBuilder::boxed()
                .layout_override(rect(x, y, 90.0, 28.0))
                .paint(PaintSpec {
                    background: color([0x00, 0x91, 0xFF, 0xFF]),
                    ..PaintSpec::default()
                })
                .a11y(ui_core::a11y::A11yOverride {
                    role: Some(ui_core::a11y::A11yRole::Label),
                    label: Some(format_smolstr!("a11y bench row {index}")),
                    ..ui_core::a11y::A11yOverride::default()
                })
                .build(tree, root)
                .expect("a11y bench box"),
        );
    }
    nodes
}

fn e4c_dpr_a11y(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let mounted = mount_a11y_boxes(&mut fixture, 2_000);
    fixture.frames(2);
    fixture.app.set_a11y_capture_for_probe(fixture.window, true);
    let one = ui_core::math::DevicePixelRatio::ONE;
    let two = ui_core::math::DevicePixelRatio::new(2.0).expect("dpr");
    let mut samples = Samples::with_capacity(40);
    let mut worst_frames = 0usize;
    let mut worst_nodes = 0usize;
    let mut worst_switch = 0u64;
    let mut toggles = 0usize;
    let mut metrics;
    loop {
        toggles += 1;
        fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .set_device_pixel_ratio(if toggles % 2 == 1 { two } else { one });
        fixture
            .app
            .set_a11y_capture_for_probe(fixture.window, false);
        fixture.app.set_a11y_capture_for_probe(fixture.window, true);
        fixture.tag_bulk();
        let started = Instant::now();
        fixture.frame();
        let first_snapshot = fixture
            .app
            .a11y_snapshot_for_probe(fixture.window)
            .expect("a11y activation must deliver a snapshot");
        let switch_ns = nanos(started.elapsed());
        metrics = Some(profile_metrics(&fixture));
        samples.add_ns(switch_ns);
        worst_switch = worst_switch.max(switch_ns);
        let mut frames = 1usize;
        let mut nodes = first_snapshot.nodes().len();
        if !first_snapshot.full || nodes < 2_000 {
            frames = 1;
            while frames < 3 {
                fixture.frame();
                frames += 1;
                let delivered = fixture
                    .app
                    .a11y_snapshot_for_probe(fixture.window)
                    .map(|snapshot| (snapshot.full, snapshot.nodes().len()));
                if let Some((full, count)) = delivered {
                    nodes = count;
                    if full && count >= 2_000 {
                        break;
                    }
                }
            }
        }
        worst_frames = worst_frames.max(frames);
        worst_nodes = worst_nodes.max(nodes);
        for _ in 0..3 {
            fixture.frame();
        }
        if samples.summary().samples >= 40 {
            break;
        }
    }
    let metrics = metrics.expect("至少一帧");
    assert!(
        worst_switch <= 10_000_000,
        "DPR + a11y 激活首帧必须 ≤10ms（最坏 {:.2} ms）",
        worst_switch as f64 / 1_000_000.0
    );
    assert!(
        worst_frames <= 3,
        "首个完整 a11y 快照必须在 ≤3 帧内交付（最坏 {worst_frames} 帧）"
    );
    assert!(
        worst_nodes >= mounted.len(),
        "完整 a11y 快照必须覆盖全部挂载节点（{worst_nodes}/{}）",
        mounted.len()
    );
    reporter.add_frame(
        "E4c_dpr_a11y_2k",
        &samples,
        metrics,
        &format!(
            "DPR 1.0<->2.0 + a11y 激活 + 2k 节点；计时 = 切换后首帧 + 首个完整 a11y 快照物化；最坏首帧 {:.2} ms，首个完整快照最坏 {worst_frames} 帧、{worst_nodes} 节点（断言 ≤10ms 且 ≤3 帧）；{}",
            worst_switch as f64 / 1_000_000.0,
            capture_profile(&fixture)
        ),
    );
}

fn e5_scroll_1px(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let (_, scroll) = mount_scroll_rows(&mut fixture, root, 10_000, 20.0, VIEWPORT);
    fixture.frames(2);
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let y = if toggle.is_multiple_of(2) { 1.0 } else { 2.0 };
        fixture
            .app
            .scroll_to(&scroll, LogicalPoint::new(px(0.0), px(y)))
            .expect("scroll 1px");
        fixture.frame();
        black_box(toggle);
    });
    let note = format!("10k 行滚动 1px; {}", capture_profile(&fixture));
    reporter.add_frame(
        "E5_scroll_1px_10k",
        &samples,
        profile_metrics(&fixture),
        &note,
    );
}
fn e6_virtual_variable(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let heights = (0..10_000usize)
        .map(|index| if index.is_multiple_of(2) { 20.0 } else { 28.0 })
        .collect::<Vec<_>>();
    let list = mount_virtual_list(&mut fixture, root, VIEWPORT, 10_000, 24.0, Some(heights));
    fixture.frames(2);
    let mounted = fixture
        .app
        .virtual_list_state(&list)
        .map_or(0, |state| state.mounted);
    let handle = fixture
        .app
        .scroll_handle(fixture.window, list.node())
        .expect("scroll handle");
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let y = if toggle.is_multiple_of(2) { 1.0 } else { 2.0 };
        fixture
            .app
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(y)))
            .expect("scroll 1px");
        fixture.frame();
        black_box(toggle);
    });
    let note = format!(
        "变高 10k 行（挂载 {mounted}）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame(
        "E6_virtual_variable_10k",
        &samples,
        profile_metrics(&fixture),
        &note,
    );
}
fn e7_text_320(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = mount_text_grid(&mut fixture, root, 40, 8, 11.0);
    fixture.frames(2);
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let next = if toggle.is_multiple_of(2) {
            SmolStr::new_static("frame a")
        } else {
            SmolStr::new_static("frame b")
        };
        fixture.app.write(&value, next);
        fixture.frame();
        black_box(toggle);
    });
    let note = format!("40x8 全变; {}", capture_profile(&fixture));
    reporter.add_frame("E7_text_320", &samples, profile_metrics(&fixture), &note);
}
fn text_band_scenario(
    handle: &tokio::runtime::Handle,
    reporter: &mut Reporter,
    label: &str,
    count: usize,
    unique: bool,
) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = mount_text_band(
        &mut fixture,
        root,
        count,
        unique,
        11.0,
        "Kytrix benchmark 0123",
    );
    fixture.frames(2);
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let next = if toggle.is_multiple_of(2) {
            SmolStr::new_static("Kytrix benchmark 0123")
        } else {
            SmolStr::new_static("Kytrix benchmark 3210")
        };
        fixture.tag_bulk();
        fixture.app.write(&value, next);
        fixture.frame();
        black_box(toggle);
    });
    let note = format!(
        "{count} 文本全变（unique={unique}）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame(label, &samples, profile_metrics(&fixture), &note);
}
#[cfg(all(windows, feature = "perf-probe"))]
fn e8b_upload_warp(
    handle: &tokio::runtime::Handle,
    reporter: &mut Reporter,
    label: &str,
    count: usize,
    band: &'static str,
    toggled: &'static str,
) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = mount_text_band(&mut fixture, root, count, false, 11.0, band);
    fixture.frames(2);
    if fixture
        .app
        .window_mut(fixture.window)
        .expect("window")
        .enable_warp_offscreen_renderer()
        .is_err()
    {
        eprintln!("scenes: WARP 离屏 renderer 不可用，{label} 不输出（上传门禁只 NOTE）");
        return;
    }
    let mut samples = Samples::with_capacity(2);
    let mut metrics = None;
    for toggle in 0..2usize {
        let next = if toggle.is_multiple_of(2) {
            band
        } else {
            toggled
        };
        fixture.tag_bulk();
        fixture.app.write(&value, SmolStr::new_static(next));
        let started = Instant::now();
        fixture.frame();
        samples.add_ns(nanos(started.elapsed()));
        metrics = Some(profile_metrics(&fixture));
    }
    let metrics = metrics.expect("两帧上传探针");
    let Some(uploaded) = metrics.uploaded_bytes else {
        eprintln!("scenes: WARP 离屏帧未回填上传字节，{label} 不输出（上传门禁只 NOTE）");
        return;
    };
    assert!(
        uploaded <= 800_000,
        "P2b 上传门禁：≤0.8 MB/帧（实际 {uploaded} B）"
    );
    reporter.add_frame(
        label,
        &samples,
        metrics,
        &format!(
            "{count} 重复文本全变 + WARP 离屏同步渲染，只测上传、不计时（samples=2）；上传 {uploaded} B/帧（instances+runs+quads+geometry），门禁 ≤0.8 MB；{}",
            capture_profile(&fixture)
        ),
    );
}

fn e10_table_200x8(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = mount_dense_table(&mut fixture, root, 200, 8);
    fixture.frames(2);
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let next = if toggle.is_multiple_of(2) {
            SmolStr::new_static("1,234.56")
        } else {
            SmolStr::new_static("1,234.57")
        };
        fixture.tag_bulk();
        fixture.app.write(&value, next);
        fixture.frame();
        black_box(toggle);
    });
    let note = format!(
        "1600 单元格全变（含 1600 绑定写扇出）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame(
        "E10_table_200x8",
        &samples,
        profile_metrics(&fixture),
        &note,
    );
}
fn e11_popup_fade_scale(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut first = Samples::with_capacity(40);
    let mut first_note = String::new();
    let mut first_metrics = FrameMetrics::default();
    let mut first_calls = 0u64;
    let mut first_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let root = fixture.root();
        let _ = painted(
            &mut fixture,
            root,
            rect(0.0, 0.0, 200.0, 40.0),
            color([0x20, 0x24, 0x2C, 0xFF]),
        );
        fixture.frame();
        open_popup(
            &mut fixture,
            fade_scale_spec(rect(100.0, 100.0, 60.0, 20.0)),
            40,
            11,
            LogicalSize::new(px(360.0), px(440.0)),
        );
        let before = alloc::snapshot();
        let started = Instant::now();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let after = alloc::snapshot();
        if index >= 8 {
            first.add_ns(elapsed);
            first_metrics = profile_metrics(&fixture);
            first_note = capture_profile(&fixture);
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                first_calls = first_calls.saturating_add(delta.alloc_calls);
                first_bytes = first_bytes.saturating_add(delta.alloc_bytes);
            }
        }
    }
    first.set_allocs(first_calls / 40, first_bytes / 40);
    reporter.add_frame(
        "E11_popup_fade_scale_first",
        &first,
        first_metrics,
        &format!(
            "生命周期口径：open_popup 返回后的第一个 UI 帧（popup 节点已 mount、首帧做 layout/paint/提交），不是设计 §4.5 的 ≤1.0ms「结构帧」基线（那行不含 popup 创建）；只计帧、popup 挂载不计入；首帧 = popup 子树结构升级建层（访问子树一次、frame_class structural，AD-101），不是整帧重绘；allocs = 被计时帧窗口；profile/metrics 取被计时同一帧；无 renderer ⇒ gpu/draw/inst/clip_ops 为 n/a，P4b 接离屏; {first_note}"
        ),
    );
    let mut mid = Samples::with_capacity(40);
    let mut mid_note = String::new();
    let mut mid_metrics = FrameMetrics::default();
    let mut mid_frames = 0u64;
    let mut mid_calls = 0u64;
    let mut mid_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let root = fixture.root();
        let _ = painted(
            &mut fixture,
            root,
            rect(0.0, 0.0, 200.0, 40.0),
            color([0x20, 0x24, 0x2C, 0xFF]),
        );
        fixture.frame();
        open_popup(
            &mut fixture,
            fade_scale_spec(rect(100.0, 100.0, 60.0, 20.0)),
            40,
            11,
            LogicalSize::new(px(360.0), px(440.0)),
        );
        fixture.frame();
        let before = alloc::snapshot();
        let (elapsed, frames, profile) = animation_batch(&mut fixture);
        let after = alloc::snapshot();
        if index >= 8
            && frames > 0
            && let Some(profile) = profile
        {
            mid.add_ns(elapsed / frames);
            mid_note = format_profile(&profile);
            mid_metrics = FrameMetrics::from_profile(Some(&profile));
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                mid_calls = mid_calls.saturating_add(delta.alloc_calls);
                mid_bytes = mid_bytes.saturating_add(delta.alloc_bytes);
                mid_frames = mid_frames.saturating_add(frames);
            }
        }
    }
    if let (Some(calls), Some(bytes)) = (
        mid_calls.checked_div(mid_frames),
        mid_bytes.checked_div(mid_frames),
    ) {
        mid.set_allocs(calls, bytes);
    }
    reporter.add_frame(
        "E11_popup_fade_scale_mid",
        &mid,
        mid_metrics,
        &format!(
            "α+scale 动画中间帧（每样本 = 整段动画总时长/真正提交的帧数，无 vsync 节拍、逐帧背靠背）；α 状态：动画进行中，P0 无公开 α 读数；frame_class = 批量窗口内所有提交帧的最高类别（按 FrameClass rank 取最大：bulk>full>structural>text>incremental>input>a11y>deferred>idle，末帧类别会随批量是否截断而抖动，故不取末帧）；p50/p95/p99 口径不变（每样本帧均值的分位）；profile/metrics 其余字段取整段动画末帧（不是样本同帧）; {mid_note}"
        ),
    );
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = painted(
        &mut fixture,
        root,
        rect(0.0, 0.0, 200.0, 40.0),
        color([0x20, 0x24, 0x2C, 0xFF]),
    );
    fixture.frame();
    open_popup(
        &mut fixture,
        fade_scale_spec(rect(100.0, 100.0, 60.0, 20.0)),
        40,
        11,
        LogicalSize::new(px(360.0), px(440.0)),
    );
    fixture.frame();
    fixture.frames(2);
    let settled = Meter::new().measure(|| {
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame(
        "E11_popup_fade_scale_settled",
        &settled,
        profile_metrics(&fixture),
        &format!(
            "动画收敛后的静态重绘帧（真终帧需 sleep 节拍，P0 近似）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn e12_dialog_scrim(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut animated = Samples::with_capacity(40);
    let mut animated_note = String::new();
    let mut animated_metrics = FrameMetrics::default();
    let mut animated_frames = 0u64;
    let mut animated_calls = 0u64;
    let mut animated_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let root = fixture.root();
        let _ = painted(
            &mut fixture,
            root,
            rect(0.0, 0.0, 200.0, 40.0),
            color([0x20, 0x24, 0x2C, 0xFF]),
        );
        fixture.frame();
        open_popup(
            &mut fixture,
            dialog_spec(rect(300.0, 100.0, 20.0, 20.0)),
            46,
            10,
            LogicalSize::new(px(420.0), px(460.0)),
        );
        fixture.frame();
        let before = alloc::snapshot();
        let (elapsed, frames, profile) = animation_batch(&mut fixture);
        let after = alloc::snapshot();
        if index >= 8
            && frames > 0
            && let Some(profile) = profile
        {
            animated.add_ns(elapsed / frames);
            animated_note = format_profile(&profile);
            animated_metrics = FrameMetrics::from_profile(Some(&profile));
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                animated_calls = animated_calls.saturating_add(delta.alloc_calls);
                animated_bytes = animated_bytes.saturating_add(delta.alloc_bytes);
                animated_frames = animated_frames.saturating_add(frames);
            }
        }
    }
    if let (Some(calls), Some(bytes)) = (
        animated_calls.checked_div(animated_frames),
        animated_bytes.checked_div(animated_frames),
    ) {
        animated.set_allocs(calls, bytes);
    }
    reporter.add_frame(
        "E12_dialog_scrim_animation",
        &animated,
        animated_metrics,
        &format!(
            "Modal+Trap+scrim FadeScale 动画帧（每样本 = 整段动画总时长/真正提交的帧数，462 节点）；α 状态：动画进行中，P0 无公开 α 读数；frame_class = 批量窗口内所有提交帧的最高类别（按 FrameClass rank 取最大：bulk>full>structural>text>incremental>input>a11y>deferred>idle，末帧类别会随批量是否截断而抖动，故不取末帧）；p50/p95/p99 口径不变（每样本帧均值的分位）；profile/metrics 其余字段取整段动画末帧（不是样本同帧）; {animated_note}"
        ),
    );
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = painted(
        &mut fixture,
        root,
        rect(0.0, 0.0, 200.0, 40.0),
        color([0x20, 0x24, 0x2C, 0xFF]),
    );
    fixture.frame();
    open_popup(
        &mut fixture,
        dialog_spec(rect(300.0, 100.0, 20.0, 20.0)),
        46,
        10,
        LogicalSize::new(px(420.0), px(460.0)),
    );
    fixture.frame();
    fixture.frames(2);
    let static_frame = Meter::new().measure(|| {
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame(
        "E12_dialog_scrim_static",
        &static_frame,
        profile_metrics(&fixture),
        &format!("scrim 静态重绘帧; {}", capture_profile(&fixture)),
    );
}
fn group_alpha_fixture(handle: &tokio::runtime::Handle) -> (Fixture, Signal<f32>) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = fixture.app.signal(0.0f32);
    let source = value;
    let style = StyleBuilder::new()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size(VIEWPORT.width, VIEWPORT.height)
        .build();
    let container = NodeBuilder::boxed()
        .style(style)
        .paint(PaintSpec {
            background: color([0x14, 0x18, 0x1E, 0xFF]),
            ..PaintSpec::default()
        })
        .bind_style(move |cx| StylePatch {
            opacity: Some(*cx.read(&source)),
            ..StylePatch::default()
        })
        .build(fixture.tree_mut(), root)
        .expect("group container");
    let _ = mount_grid(
        &mut fixture,
        container,
        10_000,
        8,
        (96.0, 32.0),
        color([0x00, 0x91, 0xFF, 0xFF]),
    );
    (fixture, value)
}
fn e13_group_alpha(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut first = Samples::with_capacity(40);
    let mut first_note = String::new();
    let mut first_metrics = FrameMetrics::default();
    let mut frame_calls = 0u64;
    let mut frame_bytes = 0u64;
    for index in 0..48usize {
        let (mut fixture, value) = group_alpha_fixture(handle);
        fixture.tag_bulk();
        let before = alloc::snapshot();
        let started = Instant::now();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let after = alloc::snapshot();
        if index >= 8 {
            first.add_ns(elapsed);
            first_metrics = profile_metrics(&fixture);
            first_note = capture_profile(&fixture);
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                frame_calls = frame_calls.saturating_add(delta.alloc_calls);
                frame_bytes = frame_bytes.saturating_add(delta.alloc_bytes);
            }
        }
        black_box(value);
    }
    first.set_allocs(frame_calls / 40, frame_bytes / 40);
    reporter.add_frame(
        "E13_group_alpha_first",
        &first,
        first_metrics,
        &format!(
            "容器 opacity 绑定 + 10k 子树首帧（只计帧，不含 App::new/mount；Bulk tag；allocs = 被计时帧窗口；无 renderer ⇒ gpu/draw/inst/clip_ops 为 n/a，P4b 接离屏）; {first_note}"
        ),
    );
    let (mut fixture, value) = group_alpha_fixture(handle);
    fixture.frames(2);
    let mut toggle = 0usize;
    let mid = Meter::new().measure(|| {
        toggle += 1;
        fixture
            .app
            .write(&value, if toggle.is_multiple_of(2) { 1.0 } else { 0.0 });
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "E13_group_alpha_mid",
        &mid,
        profile_metrics(&fixture),
        &format!(
            "α 0<->1 中间帧（10k 组）；α 状态：每轮写 0/1 交替，末帧 α 由 toggle 奇偶决定（P0 无公开 α 读数）；profile/metrics 取被计时最后一帧; {}",
            capture_profile(&fixture)
        ),
    );
    let (mut fixture, value) = group_alpha_fixture(handle);
    fixture.app.write(&value, 0.6);
    fixture.frames(2);
    let mut toggle = 0usize;
    let half = Meter::new().measure(|| {
        toggle += 1;
        fixture
            .app
            .write(&value, if toggle.is_multiple_of(2) { 0.6 } else { 0.4 });
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "E13_group_alpha_half",
        &half,
        profile_metrics(&fixture),
        &format!(
            "α∈(0,1) 中间帧（10k 组，只改 palette 合成 α，不重发射 chunk；profile/metrics 取被计时最后一帧）; {}",
            capture_profile(&fixture)
        ),
    );
    let (mut fixture, value) = group_alpha_fixture(handle);
    fixture.app.write(&value, 1.0);
    fixture.frames(2);
    let settled = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame(
        "E13_group_alpha_settled",
        &settled,
        profile_metrics(&fixture),
        &format!(
            "α=1 收敛后的静态重绘帧（Bulk tag）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn container_foreground(handle: &tokio::runtime::Handle, reporter: &mut Reporter, count: usize) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let value = fixture.app.signal(0u8);
    let source = value;
    let style = StyleBuilder::new()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size(VIEWPORT.width, VIEWPORT.height)
        .build();
    let container = NodeBuilder::boxed()
        .style(style)
        .bind_style(move |cx| {
            let level = *cx.read(&source);
            StylePatch {
                foreground: Some(color([level, 0xC0, 0x40, 0xFF])),
                ..StylePatch::default()
            }
        })
        .build(fixture.tree_mut(), root)
        .expect("foreground container");
    let tree = fixture.tree_mut();
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 20.0;
        NodeBuilder::text(format_smolstr!("consumer {index}"), text_style(11.0))
            .layout_override(rect(x, y, 94.0, 18.0))
            .build(tree, container)
            .expect("consumer");
    }
    fixture.frames(2);
    let mut toggle = 0u8;
    let samples = Meter::new().measure(|| {
        toggle = toggle.wrapping_add(1);
        fixture.app.write(&value, toggle);
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        &format!("E14_container_foreground_{count}"),
        &samples,
        profile_metrics(&fixture),
        &format!(
            "容器 foreground 变（{count} 消费者；继承属 P4a，P0 只测现状）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn e16_fanout(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut samples = Samples::with_capacity(40);
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, VIEWPORT);
        let started = Instant::now();
        let nodes = mount_boxes(&mut fixture, 10_000);
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            samples.add_ns(elapsed);
        }
        black_box(nodes.len());
    }
    reporter.add_frame(
        "E16_build_10k",
        &samples,
        FrameMetrics::default(),
        "10k 兄弟挂载（含 App 之外的建树）",
    );
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let nodes = mount_boxes(&mut fixture, 10_000);
    black_box(nodes.len());
    fixture.frames(2);
    let append = Meter::new().measure(|| {
        let node = painted(
            &mut fixture,
            root,
            rect(0.0, 0.0, 90.0, 28.0),
            color([0x40, 0x80, 0xC0, 0xFF]),
        );
        let _ = fixture.app.remove_node(fixture.window, node);
    });
    reporter.add_frame(
        "E16_append_10k",
        &append,
        FrameMetrics::default(),
        "追加 1 子到 10k 兄弟父节点（含删除复位）",
    );
    let mut reorder = Samples::with_capacity(40);
    let children: Vec<NodeId> = fixture
        .app
        .window(fixture.window)
        .expect("window")
        .tree()
        .children_ids(root)
        .collect();
    for _ in 0..8 {
        fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .tree_mut()
            .reorder_children(root, &children)
            .expect("reorder");
    }
    let mut swapped = children.clone();
    swapped.swap(0, 1);
    let mut use_swapped = false;
    for index in 0..48usize {
        let started = Instant::now();
        for _ in 0..8 {
            use_swapped = !use_swapped;
            let order = if use_swapped { &swapped } else { &children };
            fixture
                .app
                .window_mut(fixture.window)
                .expect("window")
                .tree_mut()
                .reorder_children(root, order)
                .expect("reorder");
        }
        if index >= 8 {
            reorder.add_ns(nanos(started.elapsed()) / 8);
        }
    }
    black_box(use_swapped);
    reporter.add_frame(
        "E16_insert_middle_10k",
        &reorder,
        FrameMetrics::default(),
        "10k 兄弟 order 中插（reorder_children 代表；每样本 8 次取总/8）",
    );
    let mut remove = Samples::with_capacity(40);
    for _ in 0..8 {
        let node = painted(
            &mut fixture,
            root,
            rect(0.0, 0.0, 90.0, 28.0),
            color([0x40, 0x80, 0xC0, 0xFF]),
        );
        let _ = fixture.app.remove_node(fixture.window, node);
    }
    for index in 0..48usize {
        let started = Instant::now();
        for _ in 0..8 {
            let node = painted(
                &mut fixture,
                root,
                rect(0.0, 0.0, 90.0, 28.0),
                color([0x40, 0x80, 0xC0, 0xFF]),
            );
            let _ = fixture.app.remove_node(fixture.window, node);
        }
        if index >= 8 {
            remove.add_ns(nanos(started.elapsed()) / 8);
        }
    }
    reporter.add_frame(
        "E16_remove_10k",
        &remove,
        FrameMetrics::default(),
        "10k 兄弟删除 1 子（含建节点；每样本 8 次取总/8）",
    );
    let dfs = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame(
        "E16_dfs_frame_10k",
        &dfs,
        profile_metrics(&fixture),
        &format!("10k 兄弟整帧 DFS; {}", capture_profile(&fixture)),
    );
}
#[cfg(feature = "perf-probe")]
fn e4b_dpr_text(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = mount_boxes(&mut fixture, 2_000);
    let _ = mount_text_band(&mut fixture, root, 500, true, 11.0, "Kytrix benchmark 0123");
    fixture.frames(2);
    let one = ui_core::math::DevicePixelRatio::ONE;
    let one_five = ui_core::math::DevicePixelRatio::new(1.5).expect("dpr");
    let mut samples = Samples::with_capacity(40);
    let mut worst_pending = 0usize;
    let (_initial_pending, total_text) = fixture.app.text_pending_for_probe();
    let mut worst_switch = 0u64;
    let mut toggles = 0usize;
    let mut alloc_calls = 0u64;
    let mut alloc_bytes = 0u64;
    let mut metrics;
    loop {
        toggles += 1;
        fixture
            .app
            .window_mut(fixture.window)
            .expect("window")
            .set_device_pixel_ratio(if toggles % 2 == 1 { one_five } else { one });
        fixture.tag_bulk();
        let before = alloc::snapshot();
        let started = Instant::now();
        fixture.frame();
        let switch_ns = nanos(started.elapsed());
        let after = alloc::snapshot();
        metrics = Some(profile_metrics(&fixture));
        samples.add_ns(switch_ns);
        worst_switch = worst_switch.max(switch_ns);
        if let (Some(before), Some(after)) = (before, after) {
            let delta = after.delta(before);
            alloc_calls = alloc_calls.saturating_add(delta.alloc_calls);
            alloc_bytes = alloc_bytes.saturating_add(delta.alloc_bytes);
        }
        for _ in 1..5 {
            fixture.frame();
        }
        let (pending, _) = fixture.app.text_pending_for_probe();
        worst_pending = worst_pending.max(pending);
        if samples.summary().samples >= 40 {
            break;
        }
    }
    let rounds = u64::try_from(samples.summary().samples).expect("samples");
    samples.set_allocs(alloc_calls / rounds, alloc_bytes / rounds);
    let mut metrics = metrics.expect("至少一帧");
    let complete = if total_text == 0 {
        100.0
    } else {
        100.0 * (total_text.saturating_sub(worst_pending)) as f64 / total_text as f64
    };
    assert!(
        complete >= 90.0,
        "DPR 切换后 5 帧内文本完整度必须 ≥90%（实际 {complete:.1}%，pending {worst_pending}/{total_text}）"
    );
    assert!(
        worst_switch <= 10_000_000,
        "DPR 切换首帧必须 ≤10ms（最坏 {:.2} ms）",
        worst_switch as f64 / 1_000_000.0
    );
    metrics.text_pending = Some(u32::try_from(worst_pending).unwrap_or(u32::MAX));
    metrics.text_complete = Some(complete.floor().clamp(0.0, 100.0) as u32);
    reporter.add_frame(
        "E4b_dpr_500_text_5frames",
        &samples,
        metrics,
        &format!(
            "DPR 1.0<->1.5 + 2k 盒子 + 500 唯一文本；计时帧 = 每次 DPR 切换首帧（最坏 {:.2} ms），随后 4 帧补齐，5 帧终点 pending 文本节点最坏 {worst_pending}/{total_text}（完整度 {complete:.1}%，断言 ≥90% 且首帧 ≤10ms）；{}",
            worst_switch as f64 / 1_000_000.0,
            capture_profile(&fixture)
        ),
    );
}

fn e17a_atlas_inplace_rebuild(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = mount_text_band(
        &mut fixture,
        root,
        1_000,
        true,
        11.0,
        "Kytrix benchmark 0123",
    );
    let _ = mount_boxes(&mut fixture, 9_000);
    fixture.frames(2);
    let (_pending, text_nodes) = fixture.app.text_pending_for_probe();
    assert_eq!(text_nodes, 1_000, "前置：1k 文本节点 / 9k 非文本");
    let mut samples = Samples::with_capacity(40);
    let mut worst_fanout = 0u32;
    let mut worst_epochs = 0u32;
    for index in 0..48usize {
        assert!(
            fixture
                .app
                .force_atlas_rebuild(ui_core::paint::atlas::AtlasKind::Glyph),
            "同尺寸原位重建必须成功"
        );
        fixture.tag_bulk();
        let started = Instant::now();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let profile = window_profile(&fixture).expect("换代帧必须回填 profile");
        assert_eq!(
            profile.atlas_fanout,
            Some(1_000),
            "换代帧扇出必须恰好 1k 文本节点"
        );
        assert_eq!(profile.atlas_epoch_bumps, Some(1), "单帧只允许 1 次换代");
        assert_eq!(profile.paint_scanned, Some(1_000), "9k 非文本不得被扫描");
        assert_eq!(profile.paint_emitted, Some(1_000), "必须发射 1k 文本 chunk");
        assert_eq!(profile.text_laid.unwrap_or(0), 0, "tile 原位不得重解析");
        assert_eq!(
            profile.text_reused.unwrap_or(0),
            1_000,
            "tile 原位必须全部复用（不 resolve/emit/raster）"
        );
        if index >= 8 {
            samples.add_ns(elapsed);
            worst_fanout = worst_fanout.max(profile.atlas_fanout.unwrap_or(0));
            worst_epochs = worst_epochs.max(profile.atlas_epoch_bumps.unwrap_or(0));
        }
    }
    let mut metrics = profile_metrics(&fixture);
    metrics.atlas_fanout = Some(worst_fanout);
    metrics.atlas_epoch_bumps = Some(worst_epochs);
    reporter.add_frame(
        "E17a_atlas_inplace_rebuild",
        &samples,
        metrics,
        &format!(
            "1k 唯一文本 + 9k 非文本；每轮同 extent 原位重建 1 次（tile 不移动），单帧 fanout 最坏 {worst_fanout}、epoch bump 最坏 {worst_epochs}，scanned=emitted=1000，全部行只 bump generation 复用；目标 p50≤3.66ms；{}",
            capture_profile(&fixture)
        ),
    );
}

fn mount_size_bands(
    fixture: &mut Fixture,
    parent: NodeId,
    rows_per_band: usize,
    sizes: &[f32],
) -> Signal<SmolStr> {
    let value = fixture
        .app
        .signal(SmolStr::new_static("Kytrix benchmark 0123"));
    let tree = fixture.tree_mut();
    for (band, size) in sizes.iter().copied().enumerate() {
        let style = text_style(size);
        for row in 0..rows_per_band {
            let index = band * rows_per_band + row;
            let x = (index % 8) as f32 * 96.0;
            let y = (index / 8) as f32 * 16.0;
            let source = value;
            NodeBuilder::text(format_smolstr!("row {index} item"), style.clone())
                .layout_override(rect(x, y, 94.0, 14.0))
                .bind_text(move |cx| format_smolstr!("row {index} {}", *cx.read(&source)))
                .build(tree, parent)
                .expect("size band cell");
        }
    }
    value
}

fn e17b_atlas_page_evict(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    const BANDS: [f32; 8] = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0];
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = mount_size_bands(&mut fixture, root, 125, &BANDS);
    let _ = mount_boxes(&mut fixture, 9_000);
    fixture.frames(3);
    let pages = fixture.app.atlas_page_count();
    assert_eq!(
        pages, 8,
        "前置：8 个 ppem 必须各占一页（页级淘汰的真实多页图集），实际 {pages}"
    );
    let mut samples = Samples::with_capacity(40);
    let mut worst_fanout = 0u32;
    let mut worst_epochs = 0u32;
    let mut worst_laid = 0u32;
    let mut worst_reused = u32::MAX;
    let mut page_epoch = fixture
        .app
        .glyph_atlas_page_epoch_for_probe(ui_core::paint::atlas::AtlasKind::Glyph, 0)
        .expect("page 0 epoch");
    for index in 0..48usize {
        assert!(
            fixture
                .app
                .evict_glyph_atlas_page_for_probe(ui_core::paint::atlas::AtlasKind::Glyph, 0),
            "真实页淘汰必须成功"
        );
        let next_epoch = fixture
            .app
            .glyph_atlas_page_epoch_for_probe(ui_core::paint::atlas::AtlasKind::Glyph, 0)
            .expect("page 0 epoch");
        assert_ne!(next_epoch, page_epoch, "页淘汰必须换代");
        page_epoch = next_epoch;
        fixture.tag_bulk();
        let started = Instant::now();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let profile = window_profile(&fixture).expect("换代帧必须回填 profile");
        assert_eq!(
            profile.atlas_fanout,
            Some(1_000),
            "换代帧扇出必须恰好 1k 文本节点"
        );
        assert_eq!(profile.atlas_epoch_bumps, Some(1), "单帧只允许 1 次换代");
        assert_eq!(profile.paint_scanned, Some(1_000), "9k 非文本不得被扫描");
        assert_eq!(profile.paint_emitted, Some(1_000), "必须发射 1k 文本 chunk");
        let laid = profile.text_laid.unwrap_or(0);
        let reused = profile.text_reused.unwrap_or(0);
        assert_eq!(laid + reused, 1_000, "1k 文本行必须全部命中或回落");
        assert!(
            laid <= 250,
            "只有引用被淘汰页的行回落（1/8 页 ⇒ ≤250 行），实际 {laid}"
        );
        assert!(
            reused >= 750,
            "其余行必须命中缓存复用（不 resolve/emit/raster），实际 {reused}"
        );
        if index >= 8 {
            samples.add_ns(elapsed);
            worst_fanout = worst_fanout.max(profile.atlas_fanout.unwrap_or(0));
            worst_epochs = worst_epochs.max(profile.atlas_epoch_bumps.unwrap_or(0));
            worst_laid = worst_laid.max(laid);
            worst_reused = worst_reused.min(reused);
        }
    }
    let mut metrics = profile_metrics(&fixture);
    metrics.atlas_fanout = Some(worst_fanout);
    metrics.atlas_epoch_bumps = Some(worst_epochs);
    reporter.add_frame(
        "E17b_atlas_page_evict",
        &samples,
        metrics,
        &format!(
            "1k 唯一文本（8 个 ppem 各 1 页，共 {pages} 页）+ 9k 非文本；每轮真实淘汰 page 0（tile 移动+换代），单帧 fanout 最坏 {worst_fanout}、epoch bump 最坏 {worst_epochs}；page 局部性：回落行最坏 {worst_laid}/1000（期望 125），复用行最少 {worst_reused}/1000；目标 p50≤3.66ms；{}",
            capture_profile(&fixture)
        ),
    );
}

fn e18_popup_list_scroll(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let _ = painted(
        &mut fixture,
        root,
        rect(0.0, 0.0, 200.0, 40.0),
        color([0x20, 0x24, 0x2C, 0xFF]),
    );
    fixture.frame();
    let list_cell: Rc<RefCell<Option<(VirtualList, ui_core::interaction::ScrollHandle)>>> =
        Rc::new(RefCell::new(None));
    let cell = Rc::clone(&list_cell);
    let window = fixture.window;
    fixture
        .app
        .open_popup(
            window,
            fade_scale_spec(rect(100.0, 100.0, 60.0, 20.0)),
            move |app, window, node| {
                let mut style = StyleBuilder::new()
                    .size(px(360.0), px(480.0))
                    .relative()
                    .build();
                style.clip = Clip::Bounds;
                let panel = {
                    let tree = app.window_mut(window).expect("window").tree_mut();
                    NodeBuilder::boxed().style(style).build(tree, node)?
                };
                let list = app.make_virtual_list(
                    window,
                    panel,
                    VirtualListConfig {
                        extent: px(24.0),
                        extents: None,
                        overscan: 2,
                        content_width: None,
                    },
                )?;
                app.set_virtual_items(&list, 10_000, |index| {
                    NodeBuilder::text(format_smolstr!("row {index}"), text_style(11.0))
                })?;
                let scroll = app.scroll_handle(window, panel).expect("scroll handle");
                *cell.borrow_mut() = Some((list, scroll));
                Ok(())
            },
            None,
        )
        .expect("popup with list");
    fixture.frames(2);
    let (list, scroll) = (*list_cell.borrow()).expect("list");
    let mounted = fixture
        .app
        .virtual_list_state(&list)
        .map_or(0, |state| state.mounted);
    let mut toggle = 0usize;
    let samples = Meter::new().measure(|| {
        toggle += 1;
        let y = if toggle.is_multiple_of(2) { 1.0 } else { 2.0 };
        fixture
            .app
            .scroll_to(&scroll, LogicalPoint::new(px(0.0), px(y)))
            .expect("layer scroll");
        fixture.frame();
        black_box(toggle);
    });
    let note = format!(
        "P0 scaffold：无层机制（layer 属 P4b），近似为「弹层内 10k 虚拟列表滚动 1px」（挂载 {mounted}）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame(
        "E18_popup_list_scroll",
        &samples,
        profile_metrics(&fixture),
        &note,
    );
}
fn g1_multi_pane(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let mut panes = Vec::new();
    for pane in 0..4 {
        let pane_node = container(
            &mut fixture,
            root,
            pane as f32 * 320.0,
            0.0,
            320.0,
            960.0,
            color([0x14, 0x18, 0x1E, 0xFF]),
        );
        let mut children = Vec::new();
        let tree = fixture.tree_mut();
        for row in 0..400 {
            let y = row as f32 * 24.0;
            children.push(
                NodeBuilder::boxed()
                    .layout_override(rect(0.0, y, 320.0, 22.0))
                    .paint(PaintSpec {
                        background: color([0x22, 0x28, 0x30, 0xFF]),
                        ..PaintSpec::default()
                    })
                    .build(tree, pane_node)
                    .expect("pane row"),
            );
            children.push(
                NodeBuilder::text(
                    format_smolstr!("pane{pane} row{row} 1,234.56"),
                    text_style(11.0),
                )
                .layout_override(rect(8.0, y, 300.0, 20.0))
                .build(tree, pane_node)
                .expect("pane text"),
            );
        }
        panes.push((pane_node, children));
    }
    fixture.frames(2);
    let (pane_node, children) = panes[0].clone();
    let mut toggle = 0usize;
    let point_update = Meter::new().measure(|| {
        toggle += 1;
        let node = children[(toggle % 200) * 2];
        fixture
            .app
            .request_node_repaint(fixture.window, node)
            .expect("node repaint");
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "G1_multi_pane_point_update",
        &point_update,
        profile_metrics(&fixture),
        &format!("4 pane（3204 节点）单点重绘; {}", capture_profile(&fixture)),
    );
    fixture.app.on_frame(|_| {});
    fixture.app.run_frame_hook_for_probe();
    let hook_baseline = fixture.app.frame_hook_invocations();
    let animated = children[0];
    let animation = fixture
        .app
        .animate(
            fixture.window,
            animated,
            AnimationTarget::Opacity(0.5),
            AnimationSpec::Tween {
                duration: std::time::Duration::from_secs(5),
                easing: Easing::Linear,
            },
        )
        .expect("opacity animation");
    for _ in 0..12 {
        fixture.frame();
        fixture.app.run_frame_hook_for_probe();
    }
    assert!(
        fixture.app.animations_running(fixture.window),
        "前置：G1 动画必须在测量窗口内持续"
    );
    assert_eq!(
        fixture.app.frame_hook_invocations(),
        hook_baseline,
        "G1 动画帧不得调用 run_frame_hook 的 hook（R-1；S4 的 hook 调用次数 = 0）"
    );
    fixture.app.cancel_animation(&animation);
    let pump = Meter::new().measure(|| fixture.app.run_frame_hook_for_probe());
    let pump_summary = pump.summary();
    assert!(
        pump_summary.p95_ns <= 100_000,
        "S4：每轮泵无出帧 run_frame_hook 必须 ≤0.1 ms p95（实测 {} ns，{} 样本）",
        pump_summary.p95_ns,
        pump_summary.samples
    );
    reporter.add_frame(
        "S4_g1_pump_round",
        &pump,
        FrameMetrics::default(),
        &format!(
            "4 pane（{} 节点）每轮泵无出帧 run_frame_hook（无触发源 ⇒ 不派发 hook；动画期间 hook 调用 = 0）；p95 绝对门禁 ≤100 µs",
            fixture.app.window(fixture.window).expect("window").tree().len()
        ),
    );
    let mut switch = Samples::with_capacity(40);
    for index in 0..48usize {
        for child in &children {
            let _ = fixture.app.remove_node(fixture.window, *child);
        }
        let started = Instant::now();
        let tree = fixture.tree_mut();
        for row in 0..400 {
            let y = row as f32 * 24.0;
            NodeBuilder::boxed()
                .layout_override(rect(0.0, y, 320.0, 22.0))
                .paint(PaintSpec {
                    background: color([0x26, 0x2C, 0x36, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, pane_node)
                .expect("switch row");
            NodeBuilder::text(format_smolstr!("switch row{row}"), text_style(11.0))
                .layout_override(rect(8.0, y, 300.0, 20.0))
                .build(tree, pane_node)
                .expect("switch text");
        }
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            switch.add_ns(elapsed);
        }
    }
    reporter.add_frame(
        "G1_multi_pane_switch",
        &switch,
        profile_metrics(&fixture),
        &format!(
            "pane 切换（释放+重建 800 节点+整帧，应用侧重建计入）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn canvas_quads(level: u8) -> Canvas {
    let mut canvas = Canvas::new(rect(0.0, 0.0, 60.0, 200.0));
    for index in 0..8u8 {
        canvas.push_quad(Quad {
            bounds: rect(0.0, f32::from(index) * 24.0, 60.0, 20.0),
            corner_radius: [px(2.0); 4],
            paint: QuadPaint::Solid {
                fill: color([level, 0x80, 0x40, 0xFF]),
                border: None,
            },
        });
    }
    canvas
}
fn g2_orderbook(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let price = fixture.app.signal(SmolStr::new_static("1,234.56"));
    let size = fixture.app.signal(SmolStr::new_static("0.250"));
    let mut canvases = Vec::new();
    let tree = fixture.tree_mut();
    for list in 0..2 {
        for row in 0..100 {
            let x = list as f32 * 400.0;
            let y = row as f32 * 9.0;
            NodeBuilder::boxed()
                .layout_override(rect(x, y, 320.0, 8.0))
                .paint(PaintSpec {
                    background: color([0x1C, 0x20, 0x28, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, root)
                .expect("book row");
            for (slot, source) in [(0usize, price), (1, size), (2, price)] {
                let signal = source;
                NodeBuilder::text(SmolStr::new_static("0"), text_style(8.0))
                    .layout_override(rect(x + slot as f32 * 100.0, y, 96.0, 8.0))
                    .bind_text(move |cx| (*cx.read(&signal)).clone())
                    .build(tree, root)
                    .expect("book text");
            }
            if list == 0 {
                canvases.push(
                    NodeBuilder::canvas(canvas_quads(0))
                        .layout_override(rect(x + 320.0, y, 60.0, 200.0))
                        .build(tree, root)
                        .expect("book canvas"),
                );
            }
        }
    }
    fixture.frames(2);
    let mut toggle = 0usize;
    let tick = Meter::new().measure(|| {
        toggle += 1;
        let price_text = if toggle.is_multiple_of(2) {
            SmolStr::new_static("1,234.56")
        } else {
            SmolStr::new_static("1,234.57")
        };
        fixture.app.write(&price, price_text);
        fixture.app.write(&size, SmolStr::new_static("0.251"));
        for node in &canvases {
            let _ = fixture
                .app
                .window_mut(fixture.window)
                .expect("window")
                .set_canvas(*node, canvas_quads(u8::try_from(toggle % 200).unwrap_or(0)));
            fixture
                .app
                .request_node_repaint(fixture.window, *node)
                .expect("canvas repaint");
        }
        fixture.frame();
        black_box(toggle);
    });
    let note = format!(
        "100 档 x 2 列表（800 节点，300 文本全绑定 + 25 canvas 区）；tick 10/50/250ms 档未参数化（P0 只测单 tick）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame("G2_orderbook_tick", &tick, profile_metrics(&fixture), &note);
}
fn g3_feed(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let media = fixture.app.signal(0u8);
    let viewport = WIDE;
    let mut style = StyleBuilder::new()
        .size(viewport.width, viewport.height)
        .build();
    style.clip = Clip::Bounds;
    let feed = NodeBuilder::boxed()
        .style(style)
        .build(fixture.tree_mut(), root)
        .expect("feed scroll container");
    let scroll = fixture
        .app
        .make_scroll(fixture.window, feed, ScrollConfig::default())
        .expect("feed scroll");
    fixture
        .app
        .set_scroll_content(&scroll, LogicalSize::new(viewport.width, px(50.0 * 180.0)))
        .expect("feed content");
    let tree = fixture.tree_mut();
    for item in 0..50usize {
        let y = item as f32 * 180.0;
        NodeBuilder::boxed()
            .layout_override(rect(0.0, y, 1280.0, 176.0))
            .paint(PaintSpec {
                background: color([0x18, 0x1C, 0x22, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, feed)
            .expect("feed item");
        NodeBuilder::text(format_smolstr!("item {item} headline"), text_style(13.0))
            .layout_override(rect(8.0, y + 4.0, 600.0, 18.0))
            .build(tree, feed)
            .expect("feed headline");
        NodeBuilder::text(
            format_smolstr!("item {item} body line with media"),
            text_style(11.0),
        )
        .layout_override(rect(8.0, y + 24.0, 600.0, 60.0))
        .build(tree, feed)
        .expect("feed body");
        for tile in 0..4usize {
            let x = tile as f32 * 150.0;
            NodeBuilder::boxed()
                .layout_override(rect(x, y + 90.0, 144.0, 80.0))
                .paint(PaintSpec {
                    background: color([0x20, 0x24, 0x2C, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, feed)
                .expect("feed tile");
            let source = media;
            NodeBuilder::boxed()
                .layout_override(rect(x, y + 90.0, 144.0, 80.0))
                .bind_style(move |cx| {
                    let level = *cx.read(&source);
                    StylePatch {
                        background: Some(color([level, 0x70, 0xB0, 0xFF])),
                        ..StylePatch::default()
                    }
                })
                .build(tree, feed)
                .expect("feed media placeholder");
        }
        NodeBuilder::boxed()
            .layout_override(rect(620.0, y + 4.0, 32.0, 32.0))
            .paint(PaintSpec {
                background: color([0x30, 0x34, 0x3C, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, feed)
            .expect("feed avatar");
    }
    fixture.frames(2);
    let mut toggle = 0usize;
    let scroll_samples = Meter::new().measure(|| {
        toggle += 1;
        let y = if toggle.is_multiple_of(2) { 1.0 } else { 2.0 };
        fixture
            .app
            .scroll_to(&scroll, LogicalPoint::new(px(0.0), px(y)))
            .expect("feed scroll");
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "G3_feed_scroll",
        &scroll_samples,
        profile_metrics(&fixture),
        &format!("50 条 x 24 节点滚动 1px; {}", capture_profile(&fixture)),
    );
    let mut media_toggle = 0u8;
    let arrival = Meter::new().measure(|| {
        media_toggle = media_toggle.wrapping_add(1);
        fixture.app.write(&media, media_toggle);
        fixture.frame();
        black_box(media_toggle);
    });
    reporter.add_frame(
        "G3_feed_media_arrival",
        &arrival,
        profile_metrics(&fixture),
        &format!(
            "200 媒体占位色变（媒体用色块 mock：真图片图集/上传面 P0 无公开离屏入口）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn mount_wide_table(
    fixture: &mut Fixture,
    parent: NodeId,
    rows: usize,
    columns: usize,
) -> Signal<SmolStr> {
    let tint = fixture.app.signal(0u8);
    let cell = fixture.app.signal(SmolStr::new_static("v"));
    let table = container(
        fixture,
        parent,
        0.0,
        0.0,
        WIDE.width.value(),
        WIDE.height.value(),
        color([0x10, 0x12, 0x16, 0xFF]),
    );
    for row in 0..rows {
        let y = row as f32 * 3.0;
        let row_box = container(
            fixture,
            table,
            0.0,
            y,
            WIDE.width.value(),
            3.0,
            color([0x14, 0x18, 0x1E, 0xFF]),
        );
        let tree = fixture.tree_mut();
        for column in 0..columns {
            let x = column as f32 * 64.0;
            let source = tint;
            NodeBuilder::boxed()
                .layout_override(rect(x, 0.0, 62.0, 3.0))
                .bind_style(move |cx| {
                    let level = *cx.read(&source);
                    StylePatch {
                        background: Some(color([level, 0x40, 0x60, 0xFF])),
                        ..StylePatch::default()
                    }
                })
                .build(tree, row_box)
                .expect("table cell");
            if row == 0 && column == 0 {
                let source = cell;
                NodeBuilder::text(SmolStr::new_static("v"), text_style(3.0))
                    .layout_override(rect(x, 0.0, 62.0, 3.0))
                    .bind_text(move |cx| (*cx.read(&source)).clone())
                    .build(tree, row_box)
                    .expect("live cell");
            } else {
                NodeBuilder::text(format_smolstr!("c{column}"), text_style(3.0))
                    .layout_override(rect(x, 0.0, 62.0, 3.0))
                    .build(tree, row_box)
                    .expect("table text");
            }
        }
        let tree = fixture.tree_mut();
        NodeBuilder::boxed()
            .layout_override(rect(0.0, y, WIDE.width.value(), 3.0))
            .paint(PaintSpec {
                background: color([0x2A, 0x2E, 0x36, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, table)
            .expect("table separator");
    }
    cell
}
fn g4_wide_table(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut build = Samples::with_capacity(40);
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, WIDE);
        let root = fixture.root();
        let started = Instant::now();
        let cell = mount_wide_table(&mut fixture, root, 200, 20);
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            build.add_ns(elapsed);
        }
        black_box(cell);
    }
    reporter.add_frame(
        "G4_table_build_8401",
        &build,
        FrameMetrics::default(),
        "200x20 宽表建树（8401 节点）",
    );
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let cell = mount_wide_table(&mut fixture, root, 200, 20);
    fixture.frames(2);
    let mut toggle = 0usize;
    let steady = Meter::new().measure(|| {
        toggle += 1;
        let next = if toggle.is_multiple_of(2) {
            SmolStr::new_static("1,234.56")
        } else {
            SmolStr::new_static("1,234.57")
        };
        fixture.app.write(&cell, next);
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "G4_table_steady_frame",
        &steady,
        profile_metrics(&fixture),
        &format!("live 单元格文本变更帧; {}", capture_profile(&fixture)),
    );
    let appearance = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    reporter.add_frame("G4_table_appearance_switch", &appearance, profile_metrics(&fixture), &format!("外观切换近似：整表重绘（真「颜色不进文本键」的只重发射属 P2a；P0 无公开派生色绑定入口）; {}", capture_profile(&fixture)), );
    let mut variant = 0usize;
    let font_switch = Meter::new().measure(|| {
        variant += 1;
        let family = if variant.is_multiple_of(2) {
            "Segoe UI"
        } else {
            "Tahoma"
        };
        fixture.app.set_font_stack(FontStack::new([family]));
        fixture.tag_bulk();
        fixture.frame();
        black_box(variant);
    });
    reporter.add_frame(
        "G4_table_font_switch",
        &font_switch,
        profile_metrics(&fixture),
        &format!(
            "字体切换一帧（分帧挂载属 P6 应用侧，P0 单帧全量）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn g5_gallery(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut open = Samples::with_capacity(40);
    let mut open_note = String::new();
    let mut open_metrics = FrameMetrics::default();
    let mut open_calls = 0u64;
    let mut open_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, WIDE);
        let root = fixture.root();
        let background = container(
            &mut fixture,
            root,
            0.0,
            0.0,
            WIDE.width.value(),
            WIDE.height.value(),
            color([0x10, 0x12, 0x16, 0xFF]),
        );
        let _ = mount_grid(
            &mut fixture,
            background,
            1_000,
            20,
            (64.0, 60.0),
            color([0x1C, 0x20, 0x28, 0xFF]),
        );
        fixture.frames(2);
        let before = alloc::snapshot();
        let started = Instant::now();
        let overlay = container(
            &mut fixture,
            root,
            0.0,
            0.0,
            WIDE.width.value(),
            WIDE.height.value(),
            color([0x00, 0x00, 0x00, 0x00]),
        );
        let tree = fixture.tree_mut();
        for card in 0..23usize {
            let x = (card % 5) as f32 * 240.0;
            let y = (card / 5) as f32 * 180.0;
            NodeBuilder::boxed()
                .layout_override(rect(x, y, 220.0, 160.0))
                .paint(PaintSpec {
                    background: color([0x20, 0x24, 0x2C, 0xFF]),
                    corner_radius: [px(8.0); 4],
                    ..PaintSpec::default()
                })
                .build(tree, overlay)
                .expect("gallery card");
            NodeBuilder::text(format_smolstr!("card {card}"), text_style(12.0))
                .layout_override(rect(x + 8.0, y + 8.0, 200.0, 16.0))
                .build(tree, overlay)
                .expect("gallery title");
            NodeBuilder::text(format_smolstr!("preview {card}"), text_style(10.0))
                .layout_override(rect(x + 8.0, y + 28.0, 200.0, 60.0))
                .build(tree, overlay)
                .expect("gallery preview");
            for swatch in 0..3usize {
                NodeBuilder::boxed()
                    .layout_override(rect(x + 8.0 + swatch as f32 * 40.0, y + 100.0, 36.0, 36.0))
                    .paint(PaintSpec {
                        background: color([0x30, 0x34, 0x3C, 0xFF]),
                        ..PaintSpec::default()
                    })
                    .build(tree, overlay)
                    .expect("gallery swatch");
            }
        }
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let after = alloc::snapshot();
        if index >= 8 {
            open.add_ns(elapsed);
            open_metrics = profile_metrics(&fixture);
            open_note = capture_profile(&fixture);
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                open_calls = open_calls.saturating_add(delta.alloc_calls);
                open_bytes = open_bytes.saturating_add(delta.alloc_bytes);
            }
        }
    }
    open.set_allocs(open_calls / 40, open_bytes / 40);
    reporter.add_frame(
        "G5_gallery_open",
        &open,
        open_metrics,
        &format!("打开浮层（背景 pane 1000 节点 + 23 卡 x 6 + chrome = 175）; {open_note}"),
    );
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let overlay = container(
        &mut fixture,
        root,
        0.0,
        0.0,
        WIDE.width.value(),
        WIDE.height.value(),
        color([0x00, 0x00, 0x00, 0x00]),
    );
    let mut rebuild = Samples::with_capacity(40);
    for index in 0..48usize {
        let cards: Vec<NodeId> = fixture
            .app
            .window(fixture.window)
            .expect("window")
            .tree()
            .children_ids(overlay)
            .collect();
        for card in &cards {
            let _ = fixture.app.remove_node(fixture.window, *card);
        }
        let started = Instant::now();
        let tree = fixture.tree_mut();
        for card in 0..23usize {
            let x = (card % 5) as f32 * 240.0;
            let y = (card / 5) as f32 * 180.0;
            NodeBuilder::boxed()
                .layout_override(rect(x, y, 220.0, 160.0))
                .paint(PaintSpec {
                    background: color([0x24, 0x28, 0x30, 0xFF]),
                    corner_radius: [px(8.0); 4],
                    ..PaintSpec::default()
                })
                .build(tree, overlay)
                .expect("rebuild card");
            NodeBuilder::text(format_smolstr!("query {card}"), text_style(12.0))
                .layout_override(rect(x + 8.0, y + 8.0, 200.0, 16.0))
                .build(tree, overlay)
                .expect("rebuild title");
            NodeBuilder::text(format_smolstr!("hit {card}"), text_style(10.0))
                .layout_override(rect(x + 8.0, y + 28.0, 200.0, 60.0))
                .build(tree, overlay)
                .expect("rebuild preview");
            for swatch in 0..3usize {
                NodeBuilder::boxed()
                    .layout_override(rect(x + 8.0 + swatch as f32 * 40.0, y + 100.0, 36.0, 36.0))
                    .paint(PaintSpec {
                        background: color([0x34, 0x38, 0x40, 0xFF]),
                        ..PaintSpec::default()
                    })
                    .build(tree, overlay)
                    .expect("rebuild swatch");
            }
        }
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            rebuild.add_ns(elapsed);
        }
    }
    reporter.add_frame(
        "G5_gallery_key_rebuild",
        &rebuild,
        profile_metrics(&fixture),
        &format!(
            "每按键重建 23 卡（无防抖，应用侧重建计入）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn mount_notes_document(
    fixture: &mut Fixture,
    parent: NodeId,
    tables: usize,
    rows: usize,
) -> NodeId {
    let document = container(
        fixture,
        parent,
        0.0,
        0.0,
        WIDE.width.value(),
        WIDE.height.value(),
        color([0x12, 0x14, 0x18, 0xFF]),
    );
    for table in 0..tables {
        let table_node = container(
            fixture,
            document,
            0.0,
            table as f32 * 90.0,
            1200.0,
            88.0,
            color([0x16, 0x1A, 0x20, 0xFF]),
        );
        for row in 0..rows {
            let row_y = row as f32 * 3.0;
            let row_box = container(
                fixture,
                table_node,
                0.0,
                row_y,
                1200.0,
                3.0,
                color([0x1A, 0x1E, 0x24, 0xFF]),
            );
            let tree = fixture.tree_mut();
            for column in 0..19usize {
                let x = column as f32 * 62.0;
                NodeBuilder::boxed()
                    .layout_override(rect(x, 0.0, 60.0, 3.0))
                    .paint(PaintSpec {
                        background: color([0x1E, 0x22, 0x28, 0xFF]),
                        ..PaintSpec::default()
                    })
                    .build(tree, row_box)
                    .expect("notes cell");
                NodeBuilder::text(format_smolstr!("t{table}r{row}c{column}"), text_style(3.0))
                    .layout_override(rect(x, 0.0, 60.0, 3.0))
                    .build(tree, row_box)
                    .expect("notes text");
            }
            let tree = fixture.tree_mut();
            NodeBuilder::boxed()
                .layout_override(rect(0.0, row_y, 1200.0, 3.0))
                .paint(PaintSpec {
                    background: color([0x2A, 0x2E, 0x36, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, table_node)
                .expect("notes separator");
        }
    }
    document
}
fn g6_notes(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut first = Samples::with_capacity(40);
    let mut note = String::new();
    let mut first_metrics = FrameMetrics::default();
    let mut first_calls = 0u64;
    let mut first_bytes = 0u64;
    for index in 0..48usize {
        let mut fixture = Fixture::new(handle, WIDE);
        let root = fixture.root();
        let before = alloc::snapshot();
        let started = Instant::now();
        let document = mount_notes_document(&mut fixture, root, 10, 30);
        black_box(document);
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        let after = alloc::snapshot();
        if index >= 8 {
            first.add_ns(elapsed);
            first_metrics = profile_metrics(&fixture);
            note = capture_profile(&fixture);
            if let (Some(before), Some(after)) = (before, after) {
                let delta = after.delta(before);
                first_calls = first_calls.saturating_add(delta.alloc_calls);
                first_bytes = first_bytes.saturating_add(delta.alloc_bytes);
            }
        }
    }
    first.set_allocs(first_calls / 40, first_bytes / 40);
    reporter.add_frame(
        "G6_notes_first_frame",
        &first,
        first_metrics,
        &format!(
            "64KiB notes（10 表 x 30 行 x 40 节点 = 12011）首帧（建树+首帧；分帧挂载属 P6）; {note}"
        ),
    );
    let mut fixture = Fixture::new(handle, WIDE);
    let root = fixture.root();
    let document = mount_notes_document(&mut fixture, root, 10, 30);
    fixture.frames(2);
    let mut switch = Samples::with_capacity(40);
    for index in 0..48usize {
        let tables: Vec<NodeId> = fixture
            .app
            .window(fixture.window)
            .expect("window")
            .tree()
            .children_ids(document)
            .collect();
        for table in &tables {
            let _ = fixture.app.remove_node(fixture.window, *table);
        }
        let started = Instant::now();
        for table in 0..10usize {
            let table_node = container(
                &mut fixture,
                document,
                0.0,
                table as f32 * 90.0,
                1200.0,
                88.0,
                color([0x18, 0x1C, 0x22, 0xFF]),
            );
            let tree = fixture.tree_mut();
            for row in 0..30usize {
                let row_y = row as f32 * 3.0;
                NodeBuilder::boxed()
                    .layout_override(rect(0.0, row_y, 1200.0, 3.0))
                    .build(tree, table_node)
                    .expect("switch row");
            }
        }
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            switch.add_ns(elapsed);
        }
    }
    reporter.add_frame(
        "G6_notes_form_switch",
        &switch,
        profile_metrics(&fixture),
        &format!(
            "形态切换（释放 10 表 + 重建骨架 + 整帧）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn g7_selector(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let list = mount_virtual_list(&mut fixture, root, VIEWPORT, 1, 30.0, None);
    let set_items_samples = Meter::new().measure(|| {
        fixture
            .app
            .set_virtual_items(&list, 10_000, |index| {
                NodeBuilder::text(format_smolstr!("instrument {index}"), text_style(12.0))
            })
            .expect("set items");
    });
    fixture.frames(2);
    let mounted = fixture
        .app
        .virtual_list_state(&list)
        .map_or(0, |state| state.mounted);
    let scroll = fixture
        .app
        .scroll_handle(fixture.window, list.node())
        .expect("scroll handle");
    let mut toggle = 0usize;
    let scroll_samples = Meter::new().measure(|| {
        toggle += 1;
        let y = if toggle.is_multiple_of(2) { 1.0 } else { 2.0 };
        fixture
            .app
            .scroll_to(&scroll, LogicalPoint::new(px(0.0), px(y)))
            .expect("selector scroll");
        fixture.frame();
        black_box(toggle);
    });
    reporter.add_frame(
        "G7_selector_scroll",
        &scroll_samples,
        profile_metrics(&fixture),
        &format!(
            "10k 行虚拟选择器滚动 1px（挂载 {mounted}）; {}",
            capture_profile(&fixture)
        ),
    );
    reporter.add_frame(
        "G7_selector_set_items_10k",
        &set_items_samples,
        FrameMetrics::default(),
        "set_items(10k) 应用侧 API 成本（Meter 口径：warmup 8 + 40 samples，每轮重建 10k 行；不出帧 ⇒ 无 profile）",
    );
}
fn mount_settings_page(fixture: &mut Fixture, parent: NodeId) -> (NodeId, Vec<NodeId>) {
    let page = container(
        fixture,
        parent,
        0.0,
        0.0,
        VIEWPORT.width.value(),
        VIEWPORT.height.value(),
        color([0x10, 0x12, 0x16, 0xFF]),
    );
    let mut children = Vec::new();
    let tree = fixture.tree_mut();
    for item in 0..16usize {
        children.push(
            NodeBuilder::boxed()
                .layout_override(rect(0.0, item as f32 * 32.0, 200.0, 30.0))
                .paint(PaintSpec {
                    background: color([0x18, 0x1C, 0x22, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, page)
                .expect("sidebar item"),
        );
        children.push(
            NodeBuilder::text(format_smolstr!("section {item}"), text_style(12.0))
                .layout_override(rect(8.0, item as f32 * 32.0 + 6.0, 180.0, 18.0))
                .build(tree, page)
                .expect("sidebar text"),
        );
    }
    for row in 0..26usize {
        children.push(
            NodeBuilder::text(
                format_smolstr!("ai.translation row {row}"),
                text_style(12.0),
            )
            .layout_override(rect(220.0, row as f32 * 22.0, 560.0, 20.0))
            .build(tree, page)
            .expect("page text"),
        );
    }
    for box_index in 0..500usize {
        children.push(
            NodeBuilder::boxed()
                .layout_override(rect(
                    220.0 + (box_index % 4) as f32 * 140.0,
                    580.0 + (box_index / 4) as f32 * 2.0,
                    136.0,
                    2.0,
                ))
                .paint(PaintSpec {
                    background: color([0x20, 0x24, 0x2C, 0xFF]),
                    ..PaintSpec::default()
                })
                .build(tree, page)
                .expect("page box"),
        );
    }
    (page, children)
}
fn g8_settings(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let root = fixture.root();
    let (page, children) = mount_settings_page(&mut fixture, root);
    fixture.frames(2);
    #[cfg(feature = "perf-probe")]
    {
        let pump = Meter::new().measure(|| fixture.app.run_frame_hook_for_probe());
        reporter.add_frame(
            "G8_settings_pump_round",
            &pump,
            FrameMetrics::default(),
            "每轮泵 run_frame_hook（不出帧；无触发源 ⇒ 不派发 hook，只跑 timer/completions/poll_resources）",
        );
    }
    let mut switch = Samples::with_capacity(40);
    for index in 0..48usize {
        for child in &children {
            let _ = fixture.app.remove_node(fixture.window, *child);
        }
        let started = Instant::now();
        {
            let tree = fixture.tree_mut();
            for item in 0..16usize {
                NodeBuilder::boxed()
                    .layout_override(rect(0.0, item as f32 * 32.0, 200.0, 30.0))
                    .build(tree, page)
                    .expect("switch item");
                NodeBuilder::text(format_smolstr!("section {item}"), text_style(12.0))
                    .layout_override(rect(8.0, item as f32 * 32.0 + 6.0, 180.0, 18.0))
                    .build(tree, page)
                    .expect("switch text");
            }
        }
        fixture.tag_bulk();
        fixture.frame();
        let elapsed = nanos(started.elapsed());
        if index >= 8 {
            switch.add_ns(elapsed);
        }
    }
    reporter.add_frame(
        "G8_settings_page_switch",
        &switch,
        profile_metrics(&fixture),
        &format!(
            "切页（释放+重建页面骨架+整帧）; {}",
            capture_profile(&fixture)
        ),
    );
}
fn absorb(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut fixture = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut fixture, 10_000);
    fixture.frames(3);
    let samples = Meter::new().measure(|| {
        fixture.tag_bulk();
        fixture.app.request_repaint(fixture.window).expect("window");
        fixture.frame();
    });
    let note = format!(
        "10k chunk 全脏帧连发（无渲染器 ⇒ pending_delta 不被取走，每帧 absorb 上一帧 10k chunk；「落后 2 帧」在 P0 单窗口只暴露 1 个 pending_delta 槽，真 2 帧落后属合成器 inbox，P3b 换 chunk）; {}",
        capture_profile(&fixture)
    );
    reporter.add_frame(
        "absorb_10k_chunk",
        &samples,
        profile_metrics(&fixture),
        &note,
    );
}
#[cfg(feature = "perf-probe")]
fn frame_hook(handle: &tokio::runtime::Handle, reporter: &mut Reporter) {
    let mut idle = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut idle, 1_000);
    idle.app.on_frame(|_app| {});
    idle.frames(2);
    idle.app.run_frame_hook_for_probe();
    let empty = Meter::new().measure(|| idle.app.run_frame_hook_for_probe());
    reporter.add_frame(
        "frame_hook_idle_1k",
        &empty,
        FrameMetrics::default(),
        "run_frame_hook 本体（1k 节点 + 空 hook + 无触发源；动画/空闲帧不派发 hook）",
    );
    let mut worked = Fixture::new(handle, VIEWPORT);
    let _ = mount_boxes(&mut worked, 1_000);
    let counter = worked.app.transient(0u32);
    worked.app.on_frame(move |app| {
        let value = *app.read_transient(&counter);
        app.write_transient(&counter, value.wrapping_add(1));
    });
    worked.frames(2);
    let fixed_work = Meter::new().measure(|| {
        worked.app.request_frame_hook();
        worked.app.run_frame_hook_for_probe();
    });
    let round = Meter::new().measure(|| worked.frame());
    reporter.add_frame(
        "frame_hook_work_1k",
        &fixed_work,
        FrameMetrics::default(),
        "run_frame_hook 本体（1k 节点 + 显式 request_frame_hook + 固定工作量 hook：transient 读写，不出帧）",
    );
    reporter.add_frame(
        "frame_idle_round_1k",
        &round,
        profile_metrics(&worked),
        "对照：空闲窗口整轮 app.frame()（含 run_due+completions+poll_resources+needs_frame）",
    );
}
fn frame_committed(fixture: &mut Fixture) -> bool {
    matches!(
        fixture.app.frame(fixture.window),
        Some(Ok(ui_core::window::FrameOutcome::Committed(_)))
    )
}
fn class_rank(class: FrameClass) -> u8 {
    match class {
        FrameClass::Idle => 0,
        FrameClass::Deferred => 1,
        FrameClass::A11y => 2,
        FrameClass::Input => 3,
        FrameClass::Incremental => 4,
        FrameClass::Text => 5,
        FrameClass::Structural => 6,
        FrameClass::Full => 7,
        FrameClass::Bulk => 8,
    }
}
fn higher_class(current: FrameClass, candidate: FrameClass) -> FrameClass {
    if class_rank(candidate) > class_rank(current) {
        candidate
    } else {
        current
    }
}
fn animation_batch(fixture: &mut Fixture) -> (u64, u64, Option<FrameProfile>) {
    const MAX_FRAMES: u64 = 512;
    let started = Instant::now();
    let mut frames = 0u64;
    let mut highest = None;
    let mut last = None;
    while frames < MAX_FRAMES && frame_committed(fixture) {
        frames += 1;
        last = window_profile(fixture);
        if let Some(profile) = &last {
            highest = Some(highest.map_or(profile.frame_class, |current| {
                higher_class(current, profile.frame_class)
            }));
        }
    }
    let elapsed = nanos(started.elapsed());
    if let (Some(profile), Some(highest)) = (last.as_mut(), highest) {
        profile.frame_class = highest;
    }
    (elapsed, frames, last)
}
const SCENES: [&str; 37] = [
    "e1",
    "e2",
    "e2_criterion",
    "e2c",
    "e3",
    "e4a",
    "e4b",
    "e4c",
    "e5",
    "e6",
    "e7",
    "e8",
    "e8a",
    "e8b",
    "e8b_upload_warp",
    "e8b_upload_warp_2k",
    "e9",
    "e10",
    "e11",
    "e12",
    "e13",
    "e14",
    "e16",
    "e17",
    "e17a",
    "e17b",
    "e18",
    "g1",
    "g2",
    "g3",
    "g4",
    "g5",
    "g6",
    "g7",
    "g8",
    "absorb",
    "frame_hook",
];
fn validate_filters() {
    let Ok(filter) = std::env::var("KYS_SCENES") else {
        return;
    };
    for entry in filter.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if SCENES.iter().any(|scene| scene.eq_ignore_ascii_case(entry)) {
            continue;
        }
        eprintln!(
            "scenes: KYS_SCENES 含未知场景 `{entry}`（已知：{}）",
            SCENES.join(",")
        );
        std::process::exit(2);
    }
}
fn selected(group: &str) -> bool {
    std::env::var("KYS_SCENES").map_or(true, |filter| {
        filter
            .split(',')
            .map(str::trim)
            .any(|entry| entry.eq_ignore_ascii_case(group))
    })
}
fn main() {
    validate_filters();
    let runtime = runtime();
    let handle = runtime.handle().clone();
    let mut reporter = Reporter::new();
    if selected("e1") {
        e1_single_color(&handle, &mut reporter);
    }
    if selected("e2") || selected("e2_criterion") {
        e2b_bulk_style_fanout(&handle, &mut reporter);
        e2_criterion_style_10k(&handle, &mut reporter);
    }
    if selected("e2") || selected("e2c") {
        e2c_bound_foreground_flip(&handle, &mut reporter);
    }
    if selected("e3") {
        e3_resize(&handle, &mut reporter);
    }
    #[cfg(feature = "perf-probe")]
    if selected("e4a") {
        e4a_dpr(&handle, &mut reporter);
    }
    #[cfg(feature = "perf-probe")]
    if selected("e4b") {
        e4b_dpr_text(&handle, &mut reporter);
    }
    #[cfg(feature = "perf-probe")]
    if selected("e4c") {
        e4c_dpr_a11y(&handle, &mut reporter);
    }
    if selected("e5") {
        e5_scroll_1px(&handle, &mut reporter);
    }
    if selected("e6") {
        e6_virtual_variable(&handle, &mut reporter);
    }
    if selected("e7") {
        e7_text_320(&handle, &mut reporter);
    }
    if selected("e8") || selected("e8a") {
        text_band_scenario(&handle, &mut reporter, "E8a_text_1k_unique", 1_000, true);
    }
    if selected("e8") || selected("e8b") {
        text_band_scenario(&handle, &mut reporter, "E8b_text_1k_repeat", 1_000, false);
    }
    #[cfg(all(windows, feature = "perf-probe"))]
    if selected("e8b") || selected("e8b_upload_warp") {
        e8b_upload_warp(
            &handle,
            &mut reporter,
            "E8b_upload_warp",
            1_000,
            "Kytrix benchmark 0123",
            "Kytrix benchmark 3210",
        );
    }
    #[cfg(all(windows, feature = "perf-probe"))]
    if selected("e8b") || selected("e8b_upload_warp_2k") {
        e8b_upload_warp(
            &handle,
            &mut reporter,
            "E8b_upload_warp_2k",
            2_000,
            "Kytrix benchmark 012",
            "Kytrix benchmark 321",
        );
    }
    if selected("e9") {
        text_band_scenario(&handle, &mut reporter, "E9_text_5k_stress", 5_000, true);
    }
    if selected("e10") {
        e10_table_200x8(&handle, &mut reporter);
    }
    if selected("e11") {
        e11_popup_fade_scale(&handle, &mut reporter);
    }
    if selected("e12") {
        e12_dialog_scrim(&handle, &mut reporter);
    }
    if selected("e13") {
        e13_group_alpha(&handle, &mut reporter);
    }
    if selected("e14") {
        container_foreground(&handle, &mut reporter, 10_000);
        container_foreground(&handle, &mut reporter, 800);
        e14_design_shape(&handle, &mut reporter);
    }
    if selected("e16") {
        e16_fanout(&handle, &mut reporter);
    }
    if selected("e17") || selected("e17a") {
        e17a_atlas_inplace_rebuild(&handle, &mut reporter);
    }
    if selected("e17") || selected("e17b") {
        e17b_atlas_page_evict(&handle, &mut reporter);
    }
    if selected("e18") {
        e18_popup_list_scroll(&handle, &mut reporter);
    }
    if selected("g1") {
        g1_multi_pane(&handle, &mut reporter);
    }
    if selected("g2") {
        g2_orderbook(&handle, &mut reporter);
    }
    if selected("g3") {
        g3_feed(&handle, &mut reporter);
    }
    if selected("g4") {
        g4_wide_table(&handle, &mut reporter);
    }
    if selected("g5") {
        g5_gallery(&handle, &mut reporter);
    }
    if selected("g6") {
        g6_notes(&handle, &mut reporter);
    }
    if selected("g7") {
        g7_selector(&handle, &mut reporter);
    }
    if selected("g8") {
        g8_settings(&handle, &mut reporter);
    }
    if selected("absorb") {
        absorb(&handle, &mut reporter);
    }
    if selected("frame_hook") {
        frame_hook(&handle, &mut reporter);
    }
    if reporter.is_empty() {
        let filter = std::env::var("KYS_SCENES").unwrap_or_else(|_| "<未设置>".to_owned());
        eprintln!("scenes: KYS_SCENES=`{filter}` 没有选中任何产出行的场景（不静默通过）");
        std::process::exit(3);
    }
    reporter.print();
}
