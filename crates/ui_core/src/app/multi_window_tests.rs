use std::time::Duration;
#[cfg(feature = "test-support")]
use std::{cell::Cell, rc::Rc};

use crate::{
    app::App,
    error::EngineError,
    event::Action,
    focus::behavior::FocusBehavior,
    interaction::{AnimationSpec, AnimationTarget, Easing},
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal},
    paint::{
        color::Color,
        style::{Clip, PaintSpec, StylePatch},
        style_builder::StyleBuilder,
    },
    text::TextStylePatch,
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn two_windows(
    runtime: &tokio::runtime::Runtime,
    size_a: LogicalSize,
    size_b: LogicalSize,
) -> (App, WindowId, WindowId) {
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let window_a = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("multi-a"),
        size: size_a,
        ..WindowOptions::default()
    });
    let window_b = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("multi-b"),
        size: size_b,
        ..WindowOptions::default()
    });
    (app, window_a, window_b)
}

fn frame(app: &mut App, window: WindowId) -> FrameOutcome {
    app.frame(window).expect("window exists").expect("frame")
}

fn mount_box(app: &mut App, window: WindowId, rect: LogicalRect, background: Color) -> NodeId {
    let root = app.window(window).expect("window exists").tree().root();
    NodeBuilder::boxed()
        .layout_override(rect)
        .paint(PaintSpec {
            background,
            ..PaintSpec::default()
        })
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("box")
}

fn mount_text(app: &mut App, window: WindowId, text: &'static str, rect: LogicalRect) -> NodeId {
    let root = app.window(window).expect("window exists").tree().root();
    NodeBuilder::text(text, TextStylePatch::new(px(14.0)))
        .layout_override(rect)
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("text")
}

fn mount_focusable(app: &mut App, window: WindowId, rect: LogicalRect) -> NodeId {
    let root = app.window(window).expect("window exists").tree().root();
    NodeBuilder::boxed()
        .layout_override(rect)
        .paint(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        })
        .on_click(Action::custom("focus"))
        .focus(FocusBehavior::Tab)
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("focusable")
}

fn mount_opacity_group(app: &mut App, window: WindowId, children: usize) -> (NodeId, Signal<f32>) {
    let alpha = app.signal(0.5_f32);
    let root = app.window(window).expect("window exists").tree().root();
    let source = alpha;
    let group = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .size(px(400.0), px(300.0))
                .relative()
                .build(),
        )
        .bind_style(move |cx| StylePatch {
            opacity: Some(*cx.read(&source)),
            ..StylePatch::default()
        })
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("opacity group");
    for index in 0..children {
        let x = (index % 8) as f32 * 40.0;
        let y = (index / 8) as f32 * 32.0;
        let tree = app.window_mut(window).expect("window exists").tree_mut();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(x), px(y), px(36.0), px(28.0)))
            .paint(PaintSpec {
                background: Color::from_rgba8([0x20, 0x40, 0x60, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("group child");
    }
    (group, alpha)
}

fn mount_scroll_area(app: &mut App, window: WindowId) -> NodeId {
    let root = app.window(window).expect("window exists").tree().root();
    let mut style = StyleBuilder::new()
        .size(px(200.0), px(200.0))
        .relative()
        .build();
    style.clip = Clip::Bounds;
    NodeBuilder::boxed()
        .style(style)
        .build(
            app.window_mut(window).expect("window exists").tree_mut(),
            root,
        )
        .expect("scroll area")
}

#[test]
fn each_window_keeps_its_own_palette_layer_table_and_chunk_order() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(640.0), px(480.0)),
    );
    let (group_a, _alpha) = mount_opacity_group(&mut app, window_a, 16);
    let _box_b = mount_box(
        &mut app,
        window_b,
        LogicalRect::new(px(10.0), px(10.0), px(80.0), px(40.0)),
        Color::WHITE,
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);

    let palette_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .chains()
        .palette_payload();
    let palette_b = app
        .window(window_b)
        .expect("window b")
        .tree()
        .chains()
        .palette_payload();
    assert!(
        !std::sync::Arc::ptr_eq(&palette_a, &palette_b),
        "每个窗口必须拥有自己的 palette 表（不得共享可变状态）"
    );
    let alphas_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .chains()
        .palettes()
        .alphas()
        .to_vec();
    let alphas_b = app
        .window(window_b)
        .expect("window b")
        .tree()
        .chains()
        .palettes()
        .alphas()
        .to_vec();
    assert!(
        alphas_a.iter().any(|alpha| *alpha < 1.0),
        "A 窗组透明度必须进入本窗 palette：{alphas_a:?}"
    );
    assert!(
        alphas_b.iter().all(|alpha| *alpha == 1.0),
        "B 窗 palette 不得被 A 窗的组透明度污染：{alphas_b:?}"
    );

    let order_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .order()
        .to_vec();
    let order_b = app
        .window(window_b)
        .expect("window b")
        .tree()
        .order()
        .to_vec();
    assert!(!order_a.is_empty() && !order_b.is_empty());
    assert_ne!(
        order_a.len(),
        order_b.len(),
        "两个窗口的 chunk order 必须各自独立（A 有组子树，B 只有单节点）"
    );

    let order_b_before = order_b;
    let extra = mount_box(
        &mut app,
        window_a,
        LogicalRect::new(px(400.0), px(0.0), px(40.0), px(40.0)),
        Color::BLACK,
    );
    let _ = group_a;
    let _ = extra;
    frame(&mut app, window_a);
    let order_b_after = app
        .window(window_b)
        .expect("window b")
        .tree()
        .order()
        .to_vec();
    assert_eq!(
        order_b_before, order_b_after,
        "A 窗结构变化不得改动 B 窗 order"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn damage_never_crosses_windows() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(800.0), px(600.0)),
    );
    let tint = app.signal(Color::WHITE);
    let root = app.window(window_a).expect("window a").tree().root();
    let source = tint;
    let node_a = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(16.0), px(16.0), px(64.0), px(64.0)))
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&source)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window_a).expect("window a").tree_mut(), root)
        .expect("bound box");
    let _node_b = mount_box(
        &mut app,
        window_b,
        LogicalRect::new(px(16.0), px(16.0), px(64.0), px(64.0)),
        Color::WHITE,
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);

    assert!(app.write(&tint, Color::BLACK));
    frame(&mut app, window_a);
    let record_a = app
        .window(window_a)
        .expect("window a")
        .record()
        .expect("frame record")
        .clone();
    assert!(!record_a.damage.is_empty(), "A 窗变化必须产生 damage");
    assert!(!record_a.damage_full, "A 窗单点变化不是全帧");

    frame(&mut app, window_b);
    let record_b = app
        .window(window_b)
        .expect("window b")
        .record()
        .expect("frame record")
        .clone();
    assert!(
        record_b.damage.is_empty(),
        "A 窗的 damage 不得进入 B 窗：{:?}",
        record_b.damage
    );
    assert!(!record_b.damage_full, "A 窗变化不得让 B 窗全量重画");

    app.window_mut(window_a)
        .expect("window a")
        .force_full_repaint();
    frame(&mut app, window_a);
    frame(&mut app, window_b);
    let record_b = app
        .window(window_b)
        .expect("window b")
        .record()
        .expect("frame record")
        .clone();
    assert!(record_b.damage.is_empty());
    assert!(
        !record_b.damage_full,
        "A 窗 full_damage 不得让 B 窗 full_damage"
    );
    let _ = node_a;
}

#[cfg(feature = "test-support")]
#[test]
fn a_dpi_change_is_scoped_to_one_window() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(800.0), px(600.0)),
    );
    let text_a = mount_text(
        &mut app,
        window_a,
        "dpi window a",
        LogicalRect::new(px(8.0), px(8.0), px(200.0), px(24.0)),
    );
    let text_b = mount_text(
        &mut app,
        window_b,
        "dpi window b",
        LogicalRect::new(px(8.0), px(8.0), px(200.0), px(24.0)),
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);

    let atlas_epoch = app.glyph_atlas.atlas_epoch();
    let surface_b = app.window(window_b).expect("window b").physical_surface();
    let dpi_b = app.window(window_b).expect("window b").dpi_epoch();

    let doubled = DevicePixelRatio::new(2.0).expect("2x dpr");
    app.window_mut(window_a)
        .expect("window a")
        .set_device_pixel_ratio(doubled);
    frame(&mut app, window_a);
    let record_a = app
        .window(window_a)
        .expect("window a")
        .record()
        .expect("frame record")
        .clone();
    assert!(record_a.damage_full, "A 窗 DPI 变化必须全帧重画");
    let expected = doubled.to_covering_device_rect(LogicalRect::from_origin_size(
        LogicalPoint::ZERO,
        LogicalSize::new(px(800.0), px(600.0)),
    ));
    assert_eq!(
        record_a.damage,
        vec![expected],
        "A 窗 DPI 变化必须重建整个 target（full damage = 新物理表面）"
    );
    assert_eq!(
        app.window(window_a).expect("window a").physical_surface(),
        (1600, 1200),
        "A 窗 target 必须按新 DPR 重建"
    );

    frame(&mut app, window_b);
    let record_b = app
        .window(window_b)
        .expect("window b")
        .record()
        .expect("frame record")
        .clone();
    assert!(
        record_b.damage.is_empty() && !record_b.damage_full,
        "A 窗 DPI 变化不得 damage B 窗"
    );
    assert_eq!(
        app.window(window_b).expect("window b").physical_surface(),
        surface_b,
        "A 窗 DPI 变化不得重建 B 窗 target"
    );
    assert_eq!(
        app.window(window_b).expect("window b").dpi_epoch(),
        dpi_b,
        "A 窗 DPI 变化不得 bump B 窗 dpi_epoch"
    );
    assert_eq!(
        app.glyph_atlas.atlas_epoch(),
        atlas_epoch,
        "窗口 DPI 变化不得 bump App 级图集世代"
    );
    let slot_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .text_slot(text_a)
        .expect("A text slot");
    assert_eq!(
        slot_a.dpi_epoch(),
        app.window(window_a).expect("window a").dpi_epoch(),
        "A 窗文本槽必须按本窗新 dpi_epoch 重解析"
    );
    let slot_b = app
        .window(window_b)
        .expect("window b")
        .tree()
        .text_slot(text_b)
        .expect("B text slot");
    assert_eq!(
        slot_b.dpi_epoch(),
        dpi_b,
        "B 窗文本槽不得跟随 A 窗 dpi_epoch"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn closing_one_window_releases_its_state_and_leaves_the_other_intact() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(640.0), px(480.0)),
    );
    mount_box(
        &mut app,
        window_a,
        LogicalRect::new(px(8.0), px(8.0), px(40.0), px(40.0)),
        Color::WHITE,
    );
    mount_box(
        &mut app,
        window_b,
        LogicalRect::new(px(8.0), px(8.0), px(40.0), px(40.0)),
        Color::WHITE,
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);
    let order_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .order()
        .to_vec();
    let index_a = app.window(window_a).expect("window a").frame_index();

    assert!(app.close_window(window_b));
    assert!(app.window(window_b).is_none(), "关闭后窗口句柄必须失效");
    assert_eq!(app.windows().count(), 1, "关闭后必须只剩 A 窗");
    assert!(
        !app.dpi_epochs.contains_key(&window_b),
        "关闭窗口必须清掉 dpi_epochs 记账"
    );
    assert!(
        !app.window_scopes.contains_key(&window_b),
        "关闭窗口必须释放窗口信号作用域"
    );
    assert!(
        !app.a11y_delivered.contains_key(&window_b),
        "关闭窗口必须清掉 a11y 投递记账"
    );

    frame(&mut app, window_a);
    assert!(
        app.window(window_a).expect("window a").frame_index() >= index_a,
        "A 窗在 B 关闭后仍必须可出帧"
    );
    assert_eq!(
        app.window(window_a)
            .expect("window a")
            .tree()
            .order()
            .to_vec(),
        order_a,
        "B 关闭不得改动 A 窗 order"
    );

    let window_c = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("multi-c"),
        size: LogicalSize::new(px(500.0), px(400.0)),
        ..WindowOptions::default()
    });
    mount_box(
        &mut app,
        window_c,
        LogicalRect::new(px(4.0), px(4.0), px(20.0), px(20.0)),
        Color::WHITE,
    );
    frame(&mut app, window_c);
    assert!(app.close_window(window_c));
    assert_eq!(app.windows().count(), 1, "创建/销毁循环后不得泄漏窗口");
}

#[cfg(feature = "test-support")]
#[test]
fn the_frame_hook_fires_once_per_pump_with_two_windows() {
    use crate::app::frame_hook::FrameHookTrigger;

    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(640.0), px(480.0)),
    );
    mount_box(
        &mut app,
        window_a,
        LogicalRect::new(px(8.0), px(8.0), px(40.0), px(40.0)),
        Color::WHITE,
    );
    mount_box(
        &mut app,
        window_b,
        LogicalRect::new(px(8.0), px(8.0), px(40.0), px(40.0)),
        Color::WHITE,
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);
    let calls = Rc::new(Cell::new(0usize));
    let counter = Rc::clone(&calls);
    app.on_frame(move |_app| counter.set(counter.get() + 1));
    let invocations = app.frame_hook_invocations();

    app.note_frame_hook_trigger_for_test(FrameHookTrigger::AppDirty);
    app.note_frame_hook_trigger_for_test(FrameHookTrigger::Input);
    app.note_frame_hook_trigger_for_test(FrameHookTrigger::Explicit);
    app.run_frame_hook_for_test();
    assert_eq!(calls.get(), 1, "两个窗口触发的一轮泵只能调用 hook 一次");
    assert_eq!(
        app.frame_hook_invocations(),
        invocations + 1,
        "一轮泵只允许 1 次 hook invocation"
    );

    app.run_frame_hook_for_test();
    assert_eq!(calls.get(), 1, "没有新触发时再次泵不得凭空调用 hook");
    assert_eq!(app.frame_hook_invocations(), invocations + 1);
}

#[cfg(all(test, feature = "perf-probe"))]
#[test]
fn resubmitted_chunks_stay_scoped_to_the_dpi_window() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(640.0), px(480.0)),
    );
    mount_text(
        &mut app,
        window_a,
        "resubmit a",
        LogicalRect::new(px(8.0), px(8.0), px(200.0), px(24.0)),
    );
    mount_text(
        &mut app,
        window_b,
        "resubmit b",
        LogicalRect::new(px(8.0), px(8.0), px(200.0), px(24.0)),
    );
    for _ in 0..3 {
        frame(&mut app, window_a);
        frame(&mut app, window_b);
    }
    let atlas_epoch = app.glyph_atlas.atlas_epoch();
    let doubled = DevicePixelRatio::new(2.0).expect("2x dpr");
    app.window_mut(window_a)
        .expect("window a")
        .set_device_pixel_ratio(doubled);
    frame(&mut app, window_a);
    let profile_a = app
        .window(window_a)
        .expect("window a")
        .frame_profile()
        .expect("A profile");
    assert!(
        profile_a.resubmitted_chunks.unwrap_or(0) > 0,
        "A 窗 DPI 变化必须重提交本窗 chunk：{:?}",
        profile_a.resubmitted_chunks
    );

    frame(&mut app, window_b);
    let profile_b = app
        .window(window_b)
        .expect("window b")
        .frame_profile()
        .expect("B profile");
    assert_eq!(
        profile_b.resubmitted_chunks.unwrap_or(0),
        0,
        "A 窗 DPI 变化时 B 窗 resubmitted_chunks 必须为 0"
    );
    assert_eq!(app.glyph_atlas.atlas_epoch(), atlas_epoch);
    assert_eq!(app.atlas_fanout, 0, "DPR 变化不得触发 App 级图集扇出");
}

#[cfg(feature = "test-support")]
#[test]
fn shared_atlas_glyph_uvs_and_focus_do_not_leak_across_windows() {
    let runtime = runtime();
    let (mut app, window_a, window_b) = two_windows(
        &runtime,
        LogicalSize::new(px(800.0), px(600.0)),
        LogicalSize::new(px(640.0), px(480.0)),
    );
    let node_a = mount_text(
        &mut app,
        window_a,
        "shared atlas",
        LogicalRect::new(px(8.0), px(8.0), px(300.0), px(24.0)),
    );
    let node_b = mount_text(
        &mut app,
        window_b,
        "shared atlas",
        LogicalRect::new(px(8.0), px(8.0), px(300.0), px(24.0)),
    );
    let focus_a = mount_focusable(
        &mut app,
        window_a,
        LogicalRect::new(px(8.0), px(40.0), px(80.0), px(32.0)),
    );
    frame(&mut app, window_a);
    frame(&mut app, window_b);

    let quads = |window: WindowId, node: NodeId| {
        let line = app
            .window(window)
            .expect("window exists")
            .tree()
            .text_line(node)
            .expect("laid text line");
        line.glyph_runs()
            .flat_map(|run| {
                run.quads
                    .iter()
                    .map(|quad| (quad.page, quad.gw, quad.gh, quad.uv))
            })
            .collect::<Vec<_>>()
    };
    let quads_a = quads(window_a, node_a);
    let quads_b = quads(window_b, node_b);
    assert!(!quads_a.is_empty(), "共享图集必须解析出字形");
    assert_eq!(
        quads_a, quads_b,
        "同一文本在两个窗口必须共享同一图集页与 UV（GlyphQuad UV 一致）"
    );
    let generation_a = app
        .window(window_a)
        .expect("window a")
        .tree()
        .text_line(node_a)
        .expect("line a")
        .atlas_generation;
    let generation_b = app
        .window(window_b)
        .expect("window b")
        .tree()
        .text_line(node_b)
        .expect("line b")
        .atlas_generation;
    assert_eq!(generation_a, app.glyph_atlas.atlas_epoch());
    assert_eq!(generation_b, app.glyph_atlas.atlas_epoch());

    assert!(app.set_focus(window_a, Some(focus_a)));
    assert_eq!(
        app.focus(window_a).node,
        Some(focus_a),
        "A 窗焦点必须落在 A 窗节点"
    );
    assert_eq!(
        app.focus(window_b).node,
        None,
        "A 窗焦点不得污染 B 窗焦点作用域"
    );
    assert_eq!(app.modal_scope(window_b), None);

    let _scroll = mount_scroll_area(&mut app, window_b);
    assert_eq!(app.focus(window_a).node, Some(focus_a));
    assert_eq!(app.focus(window_b).node, None);
}

#[test]
fn the_window_scheduler_builds_at_most_two_windows_per_tick_and_counts_deferrals() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let mut windows = Vec::with_capacity(4);
    for index in 0..4u8 {
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("scheduler"),
            size: LogicalSize::new(px(640.0), px(480.0)),
            ..WindowOptions::default()
        });
        mount_box(
            &mut app,
            window,
            LogicalRect::new(
                px(8.0 + f32::from(index) * 16.0),
                px(8.0),
                px(32.0),
                px(32.0),
            ),
            Color::from_rgba8([0x20, 0x60, 0xA0, 0xFF]),
        );
        app.request_repaint(window).expect("repaint");
        windows.push(window);
    }
    let first = app.frame_tick(false).expect("frame tick");
    assert_eq!(first.built, 2, "max_windows_per_tick=2 每拍最多构建 2 窗");
    assert_eq!(first.deferred, 2, "其余 2 窗必须顺延一 tick 并计数");
    let report = app.window_schedule_report();
    assert_eq!(report.max_windows_per_tick, 2);
    assert_eq!(report.deferrals, 2);
    assert!(report.built >= 2);
    let second = app.frame_tick(false).expect("frame tick");
    assert!(second.built >= 2, "被顺延的窗口下一拍必须构建");
    for window in windows {
        assert!(
            app.window(window)
                .expect("window exists")
                .frame_index()
                .get()
                >= 1,
            "顺延窗口必须在后续 tick 提交帧"
        );
    }
}

#[test]
fn frame_tick_keeps_pumping_a_running_animation_into_damage() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let window = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("animation-pump"),
        size: LogicalSize::new(px(320.0), px(240.0)),
        ..WindowOptions::default()
    });
    let node = mount_box(
        &mut app,
        window,
        LogicalRect::new(px(8.0), px(8.0), px(32.0), px(32.0)),
        Color::from_rgba8([0x20, 0x60, 0xA0, 0xFF]),
    );
    let _ = app
        .frame(window)
        .expect("window exists")
        .expect("warm frame");
    app.animate(
        window,
        node,
        AnimationTarget::Opacity(0.25),
        AnimationSpec::Tween {
            duration: Duration::from_millis(400),
            easing: Easing::Linear,
        },
    )
    .expect("animate");
    let animated = |app: &App| {
        app.window(window)
            .expect("window exists")
            .tree()
            .animated_opacity_at(node.index() as usize)
    };
    let first = app.frame_tick(false).expect("first tick");
    assert_eq!(
        first.built, 1,
        "动画起始 tick 必须构建一帧：窗口没有其它脏位时也必须由动画服务步成为候选"
    );
    let started = animated(&app);
    app.advance_clock(Duration::from_millis(100));
    let second = app.frame_tick(false).expect("second tick");
    assert_eq!(
        second.built, 1,
        "动画推进 tick 必须继续构建帧（tick_animations 产生的 damage 不得被候选过滤吞掉）"
    );
    let advanced = animated(&app);
    assert!(
        advanced < started,
        "动画透明值必须前进：{started} -> {advanced}"
    );
    assert!(
        advanced > 0.25,
        "400 ms 动画在 100 ms 时不得提前落到终值：{advanced}"
    );
    assert!(
        app.animations_running(window),
        "动画仍在运行（100 ms < 400 ms）"
    );
}

#[test]
fn a_pacing_deferred_window_keeps_the_pump_awake_instead_of_starving() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let mut windows = Vec::with_capacity(3);
    for index in 0..3u8 {
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("starvation"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        mount_box(
            &mut app,
            window,
            LogicalRect::new(
                px(8.0 + f32::from(index) * 16.0),
                px(8.0),
                px(32.0),
                px(32.0),
            ),
            Color::from_rgba8([0x20, 0x60, 0xA0, 0xFF]),
        );
        windows.push(window);
    }
    let paced = windows[2];
    let mut warm = 0;
    while warm < 2 {
        let _ = app.frame_tick(false).expect("warm tick");
        warm += 1;
    }
    for window in &windows {
        assert!(
            app.window(*window)
                .expect("window exists")
                .frame_index()
                .get()
                >= 1,
            "前置条件：三个窗口都先提交过一帧"
        );
    }
    app.window_mut(paced)
        .expect("window exists")
        .set_frame_budget_test_interval(Duration::from_millis(200));
    app.request_repaint(paced).expect("repaint");
    let armed = app.frame_tick(false).expect("warm tick");
    assert_eq!(armed.built, 1, "前置条件：paced 窗先提交一帧并起算刷新周期");
    let before = app
        .window(paced)
        .expect("window exists")
        .frame_index()
        .get();
    assert!(
        !app.window(paced)
            .expect("window exists")
            .frame_budget_admits(std::time::Instant::now(), false),
        "前置条件：paced 窗仍在刷新周期内"
    );

    for window in &windows {
        app.request_repaint(*window).expect("repaint");
    }
    let _ = app.take_pump_wake_for_test();
    let deferred = app.frame_tick(false).expect("deferred tick");
    assert_eq!(deferred.built, 2, "另外两窗必须提交");
    assert_eq!(
        deferred.deferred, 1,
        "K 顺延必须无条件记账：paced 窗被预算挡下时也要计入本次 tick 的 deferral"
    );
    assert!(
        app.window(paced)
            .expect("window exists")
            .frame_budget_deferred(),
        "paced 窗的推迟标记必须置位（平台据此保持唤醒）"
    );
    assert!(
        app.take_pump_wake_for_test(),
        "K 跳过的脏窗必须唤醒泵（否则 paced 窗在预算到期后饿死）"
    );

    std::thread::sleep(Duration::from_millis(220));
    let resumed = app.frame_tick(false).expect("resumed tick");
    assert_eq!(resumed.built, 1, "预算到期后 paced 窗必须被构建");
    assert!(
        app.window(paced)
            .expect("window exists")
            .frame_index()
            .get()
            > before,
        "paced 窗必须真正提交新帧（不是被顺延记账吞掉）"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_platform_pump_only_schedules_windows_it_reports_visible() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let mut windows = Vec::with_capacity(3);
    for index in 0..3u8 {
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("visible-subset"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        mount_box(
            &mut app,
            window,
            LogicalRect::new(
                px(8.0 + f32::from(index) * 16.0),
                px(8.0),
                px(32.0),
                px(32.0),
            ),
            Color::from_rgba8([0x20, 0x60, 0xA0, 0xFF]),
        );
        app.request_repaint(window).expect("repaint");
        windows.push(window);
    }
    let report = app
        .frame_tick_visible(false, &windows[..1])
        .expect("frame tick");
    assert_eq!(report.built, 1, "只有平台报告可见的窗口参与调度");
    assert_eq!(report.deferred, 0, "不可见窗口不是候选，不得计 K 顺延");
    assert_eq!(
        app.window(windows[1])
            .expect("window exists")
            .frame_index()
            .get(),
        0,
        "不可见窗口不得被构建"
    );
    let report = app.frame_tick(false).expect("frame tick");
    assert_eq!(report.built, 2, "后续 tick 仍按 K=2 构建其余窗口");
}

#[test]
fn creating_a_window_over_the_gpu_budget_returns_a_typed_error() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.set_window_gpu_budget(400_000_000);
    let size = LogicalSize::new(px(3840.0), px(2160.0));
    let first = app
        .try_create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("budget-a"),
            size,
            ..WindowOptions::default()
        })
        .expect("第一个 4K 窗口在 400 MB 预算内");
    assert_eq!(app.window_gpu_budget_report().windows, 1);
    let error = app
        .try_create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("budget-b"),
            size,
            ..WindowOptions::default()
        })
        .expect_err("第二个 4K 窗口必须超出 400 MB 预算");
    assert!(matches!(
        error,
        EngineError::WindowBudgetExceeded {
            windows: 1,
            requested_bytes,
            limit_bytes: 400_000_000,
        } if requested_bytes > 0
    ));
    assert_eq!(app.windows().count(), 1, "预算拒绝不得注册第二个窗口");
    assert_eq!(app.max_windows_per_tick(), 2);
    app.close_window(first);
}

#[test]
fn a_high_dpi_window_refreshes_its_estimate_before_the_next_admission() {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.set_window_gpu_budget(900_000_000);
    let size = LogicalSize::new(px(3840.0), px(2160.0));
    let first = app
        .try_create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("dpi-a"),
            size,
            ..WindowOptions::default()
        })
        .expect("第一个 4K 窗口在预算内");
    let base = app.window_gpu_budget_report().estimate_bytes;
    app.window_mut(first)
        .expect("window exists")
        .set_device_pixel_ratio(DevicePixelRatio::new(2.0).expect("positive scale"));
    let high_dpi = app.window_gpu_budget_report().estimate_bytes;
    assert!(
        high_dpi > base * 2,
        "DPI 变化后预算报告必须使用新估算（base={base} high_dpi={high_dpi}）"
    );
    let error = app
        .try_create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("dpi-b"),
            size,
            ..WindowOptions::default()
        })
        .expect_err("高 DPI 下的第二个 4K 窗口必须超出 900 MB 预算");
    assert!(matches!(
        error,
        EngineError::WindowBudgetExceeded {
            windows: 1,
            requested_bytes,
            limit_bytes: 900_000_000,
        } if requested_bytes > 0
    ));
    assert_eq!(app.windows().count(), 1);
    app.close_window(first);
}

#[cfg(windows)]
#[test]
fn offscreen_resources_go_from_pending_to_ready_through_the_worker_thread() {
    use crate::window::resources::{OffscreenBackend, WindowResourceState};

    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let window = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("worker"),
        size: LogicalSize::new(px(800.0), px(600.0)),
        ..WindowOptions::default()
    });
    mount_box(
        &mut app,
        window,
        LogicalRect::new(px(8.0), px(8.0), px(64.0), px(64.0)),
        Color::from_rgba8([0x30, 0x80, 0xD0, 0xFF]),
    );
    app.window_mut(window)
        .expect("window exists")
        .request_offscreen_resources(OffscreenBackend::Hardware)
        .expect("resource worker spawns");
    let pending = app
        .window(window)
        .expect("window exists")
        .window_resources();
    assert_eq!(pending.state, WindowResourceState::Pending);
    assert!(pending.worker_thread, "离屏资源必须由 worker 线程创建");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        app.poll_window_resources();
        let report = app
            .window(window)
            .expect("window exists")
            .window_resources();
        if report.state == WindowResourceState::Ready {
            assert!(
                report.ready_latency_ns.is_some(),
                "必须记录 pending -> ready 延迟"
            );
            assert!(
                report.gpu_target_bytes > 0,
                "离屏 persist target 必须计入每窗 GPU target bytes"
            );
            assert!(report.within_budget(), "离屏 GPU target 必须在预算内");
            break;
        }
        assert!(
            report.state != WindowResourceState::Failed,
            "硬件离屏资源创建失败（本机 D3D12 不可用）"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "资源 worker 在 20 s 内未就绪"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let started = std::time::Instant::now();
    app.frame(window).expect("window exists").expect("frame");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "worker 就绪后的首帧不得阻塞在资源创建上"
    );
    app.close_window(window);
    assert_eq!(app.windows().count(), 0, "关闭后必须回收窗口资源");
}
