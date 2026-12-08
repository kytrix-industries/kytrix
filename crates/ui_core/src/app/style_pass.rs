use smallvec::SmallVec;

use super::{App, StylePassReport};
use crate::{
    event::{KeyBinding, KeyCode, Modifiers},
    focus::visible,
    interaction::{InteractionSubscription, style},
    node::{
        dependency::{BindChannel, DependencyGraph, Owner, ReadCtx, ReadTracker},
        dirty::DirtyFlags,
        id::NodeId,
        signal::SignalId,
        tree::NodeTree,
    },
    text::{TextContent, TextStylePatch},
    window::WindowId,
};

#[cfg(feature = "test-support")]
pub(crate) fn scoped_binding_count(
    app: &App,
    window: WindowId,
    scope: crate::node::id::NodeId,
) -> usize {
    app.input_state
        .scoped_bindings
        .iter()
        .filter(|binding| binding.window == window && binding.scope == scope)
        .count()
}

pub(crate) fn bind_key(app: &mut App, binding: KeyBinding) {
    app.input_state.bindings.retain(|existing| {
        !(existing.key == binding.key && existing.modifiers == binding.modifiers)
    });
    app.input_state.bindings.push(binding);
}

pub(crate) fn bind_key_scoped(
    app: &mut App,
    window: crate::window::WindowId,
    scope: crate::node::id::NodeId,
    binding: KeyBinding,
) -> Result<(), crate::error::EngineError> {
    use crate::error::EngineError;
    let Some(target) = app.window_set.windows.get(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target.tree().get(scope)?;
    app.input_state.scoped_bindings.retain(|existing| {
        !(existing.window == window
            && existing.scope == scope
            && existing.binding.key == binding.key
            && existing.binding.modifiers == binding.modifiers)
    });
    app.input_state
        .scoped_bindings
        .push(super::ScopedKeyBinding {
            window,
            scope,
            binding,
        });
    Ok(())
}

pub(crate) fn unbind_key_scoped(
    app: &mut App,
    window: crate::window::WindowId,
    scope: crate::node::id::NodeId,
    key: KeyCode,
    modifiers: Modifiers,
) -> bool {
    let before = app.input_state.scoped_bindings.len();
    app.input_state.scoped_bindings.retain(|existing| {
        !(existing.window == window
            && existing.scope == scope
            && existing.binding.key == key
            && existing.binding.modifiers == modifiers)
    });
    app.input_state.scoped_bindings.len() != before
}

pub(crate) fn unbind_scope_keys(
    app: &mut App,
    window: crate::window::WindowId,
    scope: crate::node::id::NodeId,
) -> usize {
    let before = app.input_state.scoped_bindings.len();
    app.input_state
        .scoped_bindings
        .retain(|existing| !(existing.window == window && existing.scope == scope));
    before - app.input_state.scoped_bindings.len()
}

pub(crate) fn unbind_key(app: &mut App, key: KeyCode, modifiers: Modifiers) -> bool {
    let before = app.input_state.bindings.len();
    app.input_state
        .bindings
        .retain(|binding| !(binding.key == key && binding.modifiers == modifiers));
    app.input_state.bindings.len() != before
}

pub(crate) fn refresh_styles(app: &mut App, window: WindowId) -> Option<StylePassReport> {
    let frame_time = app.frame_time;
    let App {
        store,
        graph,
        window_set,
        text_runtime,
        ..
    } = app;
    let windows = &mut window_set.windows;
    let text = &mut text_runtime.text;
    let window_state = windows.get_mut(&window)?;
    let focus_target = window_state.paint_target();
    let focus_visible = window_state.focus_record().visible();
    let hover_target = window_state.pointer().hovered;
    let press_target = window_state.press_style_target();
    let tree = window_state.tree_mut();
    let hover_chain = style::chain(tree, hover_target);
    let press_chain = style::chain(tree, press_target);

    let mut evaluated = 0usize;
    let mut text_evaluated = 0usize;
    let mut text_changed = 0usize;
    let mut canvas_evaluated = 0usize;
    let mut follow_up = false;
    let nodes = tree.take_dirty_bind();
    for node in nodes.iter().copied() {
        let Ok(target) = tree.get(node) else {
            continue;
        };
        let channels = bind_channels(target.dirty());
        if channels.is_empty() {
            tree.clear_bind(node);
            continue;
        }
        let layout_bounds = target.layout().bounds;
        let mut bind_style = tree.take_bind_style(node);
        let mut bind_text = tree.take_bind_text(node);
        let mut bind_canvas = tree.take_bind_canvas(node);
        let mut bind_a11y = tree.take_bind_a11y(node);
        let values = store.values();
        let focus = visible::style(tree, node, focus_target, focus_visible);
        let interaction = style::InteractionStyle {
            hover: style::hover(&hover_chain, node),
            press: style::press(&press_chain, node),
            hover_chain: &hover_chain,
        };
        for channel in channels.iter().copied() {
            let tracker = ReadTracker::new();
            match channel {
                BindChannel::Style => {
                    let Some(compute) = bind_style.as_ref() else {
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    };
                    let (patch, tracker) = read_channel(
                        values,
                        focus,
                        interaction,
                        frame_time,
                        layout_bounds,
                        tracker,
                        |ctx| compute(ctx),
                    );
                    evaluated += 1;
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    tree.set_style_patch(node, patch);
                }
                BindChannel::Text => {
                    let Some(bind) = bind_text.as_ref() else {
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    };
                    let (value, tracker) = read_channel(
                        values,
                        focus,
                        interaction,
                        frame_time,
                        layout_bounds,
                        tracker,
                        |ctx| bind(ctx),
                    );
                    text_evaluated += 1;
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    let style = tree
                        .text_content(node)
                        .map_or_else(TextStylePatch::default, |content| content.style.clone());
                    let changed = tree
                        .text_content(node)
                        .is_none_or(|content| content.text != value);
                    if changed {
                        let mut content = tree
                            .text_content(node)
                            .cloned()
                            .unwrap_or_else(|| TextContent::new(value.clone(), style.clone()));
                        content.text = value;
                        content.style = style;
                        let clipped_runs = content.clip_runs_to_text();
                        if clipped_runs > 0 {
                            text.push_diagnostics(vec![
                                crate::text::TextDiagnostic::TextRunClipped { runs: clipped_runs },
                            ]);
                        }
                        tree.set_text_content(node, content);
                        text_changed += 1;
                        tree.mark_paint(node);
                        tree.mark_a11y(node);
                    }
                }
                BindChannel::A11y => {
                    let Some(bind) = bind_a11y.as_ref() else {
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    };
                    let (value, tracker) = read_channel(
                        values,
                        focus,
                        interaction,
                        frame_time,
                        layout_bounds,
                        tracker,
                        |ctx| bind(ctx),
                    );
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    let _ = crate::a11y::tree::write_a11y_patch(tree, node, value);
                }
                BindChannel::Canvas => {
                    let Some(bind) = bind_canvas.as_ref() else {
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    };
                    let stale_deps = tree
                        .channel_deps(node, BindChannel::Canvas)
                        .is_some_and(|deps| deps.iter().any(|signal| !store.is_live(*signal)));
                    if stale_deps {
                        bind_canvas = None;
                        tree.clear_canvas_bind_bounds(node);
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    }
                    let (value, tracker) = read_channel(
                        values,
                        focus,
                        interaction,
                        frame_time,
                        layout_bounds,
                        tracker,
                        |ctx| bind(ctx),
                    );
                    canvas_evaluated += 1;
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    let changed = tree
                        .canvas(node)
                        .is_none_or(|existing| existing.as_ref() != &value);
                    if changed {
                        tree.set_canvas(node, value);
                    }
                    tree.set_canvas_bind_bounds(node, layout_bounds);
                }
            }
        }
        if let Some(compute) = bind_style.take() {
            tree.put_bind_style(node, compute);
        }
        if let Some(bind) = bind_text.take() {
            tree.put_bind_text(node, bind);
        }
        if let Some(bind) = bind_canvas.take() {
            tree.put_bind_canvas(node, bind);
        }
        if let Some(bind) = bind_a11y.take() {
            tree.put_bind_a11y(node, bind);
        }
        tree.clear_bind(node);
    }
    tree.recycle(nodes);

    let layout_dirty = tree.has_layout_work();
    let paint_dirty = tree.has_paint_work();
    Some(StylePassReport {
        evaluated,
        layout_dirty,
        paint_dirty,
        wake_requested: app.wake_requested,
        follow_up,
        text_evaluated,
        text_changed,
        canvas_evaluated,
    })
}

fn bind_channels(flags: DirtyFlags) -> SmallVec<[BindChannel; 4]> {
    let mut channels = SmallVec::new();
    for channel in BindChannel::ALL {
        if flags.contains(channel.bind_flag()) {
            channels.push(channel);
        }
    }
    channels
}

fn read_channel<T>(
    values: &[crate::node::signal::SignalSlot],
    focus: crate::focus::visible::FocusStyle,
    interaction: style::InteractionStyle<'_>,
    frame_time: std::time::Instant,
    layout_bounds: crate::math::LogicalRect,
    mut tracker: ReadTracker,
    read: impl FnOnce(&mut ReadCtx<'_>) -> T,
) -> (T, ReadTracker) {
    let value = {
        let mut ctx = ReadCtx::new(
            values,
            focus,
            interaction,
            frame_time,
            layout_bounds,
            &mut tracker,
        );
        read(&mut ctx)
    };
    (value, tracker)
}

fn commit_channel(
    tree: &mut NodeTree,
    graph: &mut DependencyGraph,
    window: WindowId,
    node: NodeId,
    channel: BindChannel,
    tracker: ReadTracker,
) -> bool {
    let old: SmallVec<[SignalId; 8]> = tree
        .channel_deps(node, channel)
        .map_or_else(SmallVec::new, |deps| deps.iter().copied().collect());
    let subscription = InteractionSubscription::new(
        tracker.reads_focus(),
        tracker.reads_hover(),
        tracker.reads_pressed(),
    );
    let follow_up = tracker.wake_requested();
    for ancestor in tracker.hover_ancestors() {
        debug_assert!(
            *ancestor == node || tree.is_ancestor(*ancestor, node),
            "hover_contains 的查询节点必须是读取节点的自身或祖先"
        );
    }
    graph.replace_deps(
        Owner {
            window,
            node,
            channel,
        },
        &old,
        tracker.as_slice(),
    );
    tree.set_channel_deps(node, channel, tracker.into_inner());
    tree.set_channel_interaction(node, channel, subscription);
    follow_up
}

fn clear_channel(
    tree: &mut NodeTree,
    graph: &mut DependencyGraph,
    window: WindowId,
    node: NodeId,
    channel: BindChannel,
) {
    let old: SmallVec<[SignalId; 8]> = tree
        .channel_deps(node, channel)
        .map_or_else(SmallVec::new, |deps| deps.iter().copied().collect());
    graph.replace_deps(
        Owner {
            window,
            node,
            channel,
        },
        &old,
        &[],
    );
    tree.set_channel_deps(node, channel, SmallVec::new());
    tree.set_channel_interaction(node, channel, InteractionSubscription::EMPTY);
}

pub(crate) fn invalidate(app: &mut App, signal: SignalId) {
    app.note_frame_hook_trigger(crate::app::frame_hook::FrameHookTrigger::AppDirty);
    let App {
        graph, window_set, ..
    } = app;
    let windows = &mut window_set.windows;
    let Some(owners) = graph.dependents_mut(signal) else {
        return;
    };
    owners.retain(|owner| {
        windows
            .get(&owner.window)
            .is_some_and(|w| w.tree().get(owner.node).is_ok())
    });
    if owners.is_empty() {
        graph.remove_signal(signal);
        return;
    }
    let snapshot: SmallVec<[Owner; 8]> = owners.iter().copied().collect();
    let mut marked = 0usize;
    for owner in snapshot {
        let Owner {
            window,
            node,
            channel,
        } = owner;
        let Some(target) = windows.get_mut(&window) else {
            continue;
        };
        if target.tree_mut().mark_bind_channel(node, channel) {
            marked += 1;
        }
    }
    if marked > 0 {
        app.wake();
    }
}

#[cfg(test)]
mod tests {
    use smol_str::SmolStr;

    use super::{App, refresh_styles};
    use crate::{
        math::px,
        node::builder::NodeBuilder,
        text::{InlineAlign, InlineBoxSpec, TextRun, TextStylePatch},
        window::WindowOptions,
    };

    fn new_app() -> (tokio::runtime::Runtime, App) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let app = App::new(runtime.handle().clone());
        (runtime, app)
    }

    #[test]
    fn bind_text_preserves_runs() {
        use crate::paint::color::Color;

        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let signal = app.signal(SmolStr::new_static("abcdef"));
        let bold = TextStylePatch::new(px(16.0)).with_weight(700);
        let red = TextStylePatch::new(px(16.0)).with_color(Color::WHITE);
        let node = {
            let w = app.window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::text("abcdef", TextStylePatch::new(px(16.0)))
                .runs([
                    TextRun::new(0..2, bold.clone()),
                    TextRun::new(2..6, red.clone()),
                ])
                .bind_text(move |cx| cx.read(&signal).clone())
                .build(w.tree_mut(), root)
                .expect("build")
        };
        let _ = refresh_styles(&mut app, window);
        let content = app
            .window(window)
            .expect("window")
            .tree()
            .text_content(node)
            .expect("text")
            .clone();
        assert_eq!(content.runs().len(), 2, "runs 在 bind_text 后必须保留");
        assert_eq!(content.runs()[0].range, 0..2);
        assert_eq!(content.runs()[0].style, bold);
        assert_eq!(content.runs()[1].range, 2..6);
        assert_eq!(content.runs()[1].style, red);
    }

    #[test]
    fn bind_text_crops_runs_to_the_new_text_and_diagnoses() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let signal = app.signal(SmolStr::new_static("abcdef"));
        let bold = TextStylePatch::new(px(16.0)).with_weight(700);
        let node = {
            let w = app.window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::text("abcdef", TextStylePatch::new(px(16.0)))
                .runs([TextRun::new(0..2, bold.clone()), TextRun::new(2..6, bold)])
                .bind_text(move |cx| cx.read(&signal).clone())
                .build(w.tree_mut(), root)
                .expect("build")
        };
        let _ = refresh_styles(&mut app, window);
        app.write(&signal, SmolStr::new_static("abc"));
        let _ = refresh_styles(&mut app, window);
        let content = app
            .window(window)
            .expect("window")
            .tree()
            .text_content(node)
            .expect("text")
            .clone();
        assert_eq!(content.text, "abc");
        assert_eq!(content.runs().len(), 2, "裁剪保留 run（只内收区间）");
        assert_eq!(content.runs()[1].range, 2..3, "越界端点按新文本内收");
        assert!(
            app.text_diagnostics().iter().any(|diagnostic| matches!(
                diagnostic,
                crate::text::TextDiagnostic::TextRunClipped { runs } if *runs == 1
            )),
            "裁剪必须可观测：{:?}",
            app.text_diagnostics()
        );
    }

    #[test]
    fn bind_text_preserves_runs_and_inline_boxes_together() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let signal = app.signal(SmolStr::new_static("a b"));
        let spec = InlineBoxSpec {
            id: 9,
            index: 2,
            size: crate::math::LogicalSize::new(px(8.0), px(8.0)),
            baseline: None,
            align: InlineAlign::Baseline,
            paint: None,
        };
        let node = {
            let w = app.window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::text("a b", TextStylePatch::new(px(16.0)))
                .runs([TextRun::new(
                    0..1,
                    TextStylePatch::new(px(16.0)).with_weight(700),
                )])
                .inline_boxes([spec])
                .bind_text(move |cx| cx.read(&signal).clone())
                .build(w.tree_mut(), root)
                .expect("build")
        };
        let _ = refresh_styles(&mut app, window);
        let content = app
            .window(window)
            .expect("window")
            .tree()
            .text_content(node)
            .expect("text")
            .clone();
        assert_eq!(content.text, "a b");
        assert_eq!(content.runs().len(), 1);
        assert_eq!(content.inline_boxes.len(), 1);
    }

    fn canvas_of_width(width: f32) -> crate::paint::canvas::Canvas {
        let bounds = crate::math::LogicalRect::new(px(0.0), px(0.0), px(width), px(40.0));
        let mut canvas = crate::paint::canvas::Canvas::new(bounds);
        canvas.push_quad(crate::paint::primitive::Quad {
            bounds,
            corner_radius: [px(0.0); 4],
            paint: crate::paint::primitive::QuadPaint::Solid {
                fill: crate::paint::color::Color::WHITE,
                border: None,
            },
        });
        canvas
    }

    fn canvas_node(
        app: &mut App,
        window: crate::window::WindowId,
        bind: impl Fn(&mut crate::node::dependency::ReadCtx<'_>) -> crate::paint::canvas::Canvas
        + 'static,
    ) -> crate::node::id::NodeId {
        let w = app.window_mut(window).expect("window");
        let root = w.tree().root();
        NodeBuilder::canvas(crate::paint::canvas::Canvas::default())
            .layout_override(crate::math::LogicalRect::new(
                px(0.0),
                px(0.0),
                px(40.0),
                px(40.0),
            ))
            .bind_canvas(bind)
            .build(w.tree_mut(), root)
            .expect("build")
    }

    fn canvas_width(
        app: &App,
        window: crate::window::WindowId,
        node: crate::node::id::NodeId,
    ) -> f32 {
        app.window(window)
            .expect("window")
            .tree()
            .canvas(node)
            .expect("canvas")
            .bounds()
            .size
            .width
            .value()
    }

    #[test]
    fn bind_canvas_evaluates_once_and_recomputes_only_on_dependency_change() {
        use std::{cell::Cell, rc::Rc};

        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let signal = app.signal(20.0f32);
        let evaluations = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&evaluations);
        let node = canvas_node(&mut app, window, move |cx| {
            counter.set(counter.get() + 1);
            let width = *cx.read(&signal);
            canvas_of_width(width)
        });
        let first = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(first.canvas_evaluated, 1, "首次求值必须走 canvas 通道");
        assert_eq!(evaluations.get(), 1);
        assert_eq!(canvas_width(&app, window, node), 20.0);
        assert_eq!(
            app.window(window)
                .expect("window")
                .tree()
                .canvas_generation(node),
            Some(1),
            "首次求值必须写入 canvas"
        );

        let steady = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(steady.canvas_evaluated, 0, "干净通道不得重算");
        assert_eq!(evaluations.get(), 1, "干净通道不得调用闭包");
        assert_eq!(
            app.window(window)
                .expect("window")
                .tree()
                .canvas_generation(node),
            Some(1),
            "干净通道不得重写 canvas"
        );

        assert!(app.write(&signal, 30.0));
        let changed = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(changed.canvas_evaluated, 1);
        assert_eq!(evaluations.get(), 2);
        assert_eq!(canvas_width(&app, window, node), 30.0);
        assert_eq!(
            app.window(window)
                .expect("window")
                .tree()
                .canvas_generation(node),
            Some(2)
        );
    }

    #[test]
    fn bind_canvas_writes_only_when_content_differs_and_manual_set_canvas_still_applies() {
        use std::{cell::Cell, rc::Rc};

        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let evaluations = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&evaluations);
        let node = canvas_node(&mut app, window, move |_cx| {
            counter.set(counter.get() + 1);
            canvas_of_width(25.0)
        });
        let _ = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(evaluations.get(), 1);
        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.mark_bind(node));
        let again = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(again.canvas_evaluated, 1);
        assert_eq!(evaluations.get(), 2);
        assert_eq!(
            app.window(window)
                .expect("window")
                .tree()
                .canvas_generation(node),
            Some(1),
            "产出内容相同时不得重写 canvas"
        );

        assert!(
            app.window_mut(window)
                .expect("window")
                .set_canvas(node, canvas_of_width(55.0))
                .expect("set_canvas")
        );
        assert_eq!(canvas_width(&app, window, node), 55.0);
        let manual = app
            .window(window)
            .expect("window")
            .tree()
            .canvas_generation(node);
        let _ = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(
            canvas_width(&app, window, node),
            55.0,
            "干净通道不得覆盖手动 canvas"
        );
        assert_eq!(
            app.window(window)
                .expect("window")
                .tree()
                .canvas_generation(node),
            manual
        );

        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.mark_bind(node));
        let _ = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(
            canvas_width(&app, window, node),
            25.0,
            "通道重新求值后必须写回 bind 产出的 canvas"
        );
    }

    #[test]
    fn bind_canvas_recomputes_while_a_progress_animation_advances_then_stops() {
        use std::{
            cell::{Cell, RefCell},
            rc::Rc,
        };

        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let handle_slot: Rc<RefCell<Option<crate::interaction::AnimationHandle>>> =
            Rc::new(RefCell::new(None));
        let evaluations = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&evaluations);
        let bind_handle = Rc::clone(&handle_slot);
        let node = canvas_node(&mut app, window, move |cx| {
            counter.set(counter.get() + 1);
            let progress = bind_handle
                .borrow()
                .as_ref()
                .map_or(0.0, |handle| cx.read_animation(handle.clone()));
            canvas_of_width(progress * 40.0)
        });
        let _ = refresh_styles(&mut app, window).expect("style pass");
        let _ = app.frame(window).expect("window").expect("warm frame");
        let baseline = evaluations.get();
        assert_eq!(canvas_width(&app, window, node), 0.0);

        let (_id, handle) = app
            .animate_progress(
                window,
                &[node],
                crate::interaction::AnimationSpec::tween(
                    std::time::Duration::from_millis(48),
                    crate::interaction::Easing::Linear,
                ),
            )
            .expect("animate progress");
        handle_slot.replace(Some(handle));
        let mut observed = Vec::new();
        for _ in 0..3 {
            app.advance_clock(std::time::Duration::from_millis(16));
            let _ = app.frame(window).expect("window").expect("frame");
            observed.push(canvas_width(&app, window, node));
        }
        assert_eq!(evaluations.get() - baseline, 3, "动画帧必须逐帧重算 canvas");
        assert!(
            observed[0] > 0.0 && observed[0] < 40.0,
            "中间帧必须出现介于两端之间的 canvas：{observed:?}"
        );
        assert!(
            observed.windows(2).all(|pair| pair[1] >= pair[0]),
            "canvas 宽度必须单调上升：{observed:?}"
        );
        assert!(!app.animations_running(window));
        assert_eq!(canvas_width(&app, window, node), 40.0);

        let settled = evaluations.get();
        for _ in 0..3 {
            app.advance_clock(std::time::Duration::from_millis(16));
            let _ = app.frame(window).expect("window").expect("frame");
        }
        assert_eq!(
            evaluations.get(),
            settled,
            "动画结束后稳态帧不得再重算 canvas"
        );
    }

    #[test]
    fn read_ctx_frame_time_is_the_begin_frame_present_deadline_and_falls_back_to_the_clock() {
        use std::{cell::Cell, rc::Rc, time::Duration};

        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let recorded = Rc::new(Cell::new(None));
        let sink = Rc::clone(&recorded);
        {
            let w = app.window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::boxed()
                .bind_style(move |cx| {
                    sink.set(Some(cx.frame_time()));
                    crate::paint::style::StylePatch::default()
                })
                .build(w.tree_mut(), root)
                .expect("build");
        }
        let clock_time = app.clock();
        let deadline = clock_time + Duration::from_secs(5);
        let period = Duration::from_millis(8);
        let frame_clock = app.window(window).expect("window").frame_clock().clone();
        assert!(frame_clock.request_frame());
        assert!(frame_clock.note_vsync(deadline - period, period));
        let _ = app.begin_frame_tick().expect("begin frame tick");
        assert_eq!(
            recorded.get(),
            Some(deadline),
            "ReadCtx::frame_time 必须是当前 BeginFrame.present_deadline"
        );

        let node = app
            .window(window)
            .expect("window")
            .tree()
            .child_at(app.window(window).expect("window").tree().root(), 0)
            .expect("node");
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_bind(node);
        let _ = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(
            recorded.get(),
            Some(app.clock()),
            "无帧路径必须回退到 app.clock"
        );
    }

    #[test]
    fn each_window_frame_uses_its_own_begin_frame_present_deadline() {
        use std::{cell::Cell, rc::Rc, time::Duration};

        let (_runtime, mut app) = new_app();
        let first = app.create_window(WindowOptions::default());
        let second = app.create_window(WindowOptions::default());
        let first_seen = Rc::new(Cell::new(None));
        let second_seen = Rc::new(Cell::new(None));
        for (window, observed) in [
            (first, Rc::clone(&first_seen)),
            (second, Rc::clone(&second_seen)),
        ] {
            let w = app.window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::boxed()
                .bind_style(move |cx| {
                    observed.set(Some(cx.frame_time()));
                    crate::paint::style::StylePatch::default()
                })
                .build(w.tree_mut(), root)
                .expect("build");
        }
        let base = app.clock();
        let first_deadline = base + Duration::from_secs(3);
        let second_deadline = base + Duration::from_secs(9);
        let period = Duration::from_millis(8);
        for (window, deadline) in [(first, first_deadline), (second, second_deadline)] {
            let frame_clock = app.window(window).expect("window").frame_clock().clone();
            assert!(frame_clock.request_frame());
            assert!(frame_clock.note_vsync(deadline - period, period));
        }
        let report = app.begin_frame_tick().expect("begin frame tick");
        assert_eq!(report.built, 2, "两个窗口都必须构建帧");
        assert_eq!(first_seen.get(), Some(first_deadline));
        assert_eq!(second_seen.get(), Some(second_deadline));
        assert_eq!(
            app.frame_time(),
            app.clock(),
            "帧构建结束后 frame_time 必须回落到时钟，不得跨窗口泄漏"
        );
    }

    #[test]
    fn a_bound_canvas_paints_like_a_manual_canvas() {
        let mut app = crate::test_support::app::TestApp::new();
        let window = app.window_id();
        let signal = app.app_mut().signal(24.0f32);
        let node = {
            let w = app.app_mut().window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::canvas(crate::paint::canvas::Canvas::default())
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .size(px(40.0), px(40.0))
                        .build(),
                )
                .bind_canvas(move |cx| canvas_of_width(*cx.read(&signal)))
                .build(w.tree_mut(), root)
                .expect("build")
        };
        let _ = app.drain().expect("frame");
        assert!(
            app.probe()
                .bounds(node)
                .is_some_and(|bounds| bounds.size.width != px(0.0)),
            "bind 产出的 canvas 节点必须参与布局"
        );
        let rendered = app.rendered().expect("committed frame");
        let record = rendered
            .canvases
            .iter()
            .find(|record| record.node == node)
            .expect("bind 产出的 canvas 必须进入绘制");
        assert!(
            !record.canvas.primitives().is_empty(),
            "bind 产出的 canvas 内容必须被绘制"
        );
        assert_eq!(record.canvas.bounds().size.width.value(), 24.0);

        assert!(app.app_mut().write(&signal, 32.0));
        let _ = app.drain().expect("repaint frame");
        let rendered = app.rendered().expect("committed frame");
        let record = rendered
            .canvases
            .iter()
            .find(|record| record.node == node)
            .expect("canvas record");
        assert_eq!(
            record.canvas.bounds().size.width.value(),
            32.0,
            "依赖变化后绘制内容必须更新"
        );
    }

    fn set_canvas_layout_width(
        app: &mut App,
        window: crate::window::WindowId,
        node: crate::node::id::NodeId,
        width: f32,
    ) {
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(
                node,
                Some(crate::layout::LayoutOverride::new(
                    crate::math::LogicalRect::new(px(0.0), px(0.0), px(width), px(40.0)),
                )),
            )
            .expect("layout override");
    }

    #[test]
    fn bind_canvas_reads_layout_bounds_and_recomputes_after_layout_changes() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let node = canvas_node(&mut app, window, |cx| {
            canvas_of_width(cx.layout_bounds().size.width.value())
        });
        let first = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(first.canvas_evaluated, 1);
        assert_eq!(
            canvas_width(&app, window, node),
            0.0,
            "布局前的 bounds 必须按零尺寸求值"
        );

        let _ = app.frame(window).expect("window").expect("frame");
        assert_eq!(
            canvas_width(&app, window, node),
            40.0,
            "首帧布局后必须在同一帧用真实 bounds 重算 canvas"
        );

        let steady = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(steady.canvas_evaluated, 0, "bounds 未变时不得重算 canvas");

        set_canvas_layout_width(&mut app, window, node, 80.0);
        let _ = app.frame(window).expect("window").expect("frame");
        assert_eq!(
            canvas_width(&app, window, node),
            80.0,
            "布局变化后必须在同一帧用新 bounds 重算 canvas"
        );
    }

    #[test]
    fn clear_canvas_bind_keeps_the_painted_canvas_and_stops_evaluation() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let scope = app.signal_scope();
        let width = app.signal_scoped(scope, 24.0f32);
        let node = canvas_node(&mut app, window, move |cx| {
            canvas_of_width(*cx.read(&width))
        });
        let _ = app.frame(window).expect("window").expect("warm frame");
        assert_eq!(canvas_width(&app, window, node), 24.0);
        assert!(app.clear_canvas_bind(window, node));
        assert!(
            !app.clear_canvas_bind(window, node),
            "重复解除 canvas 绑定必须返回 false"
        );
        app.release_scope(scope);
        set_canvas_layout_width(&mut app, window, node, 80.0);
        let _ = app
            .frame(window)
            .expect("window")
            .expect("post-release frame");
        assert_eq!(
            canvas_width(&app, window, node),
            24.0,
            "解除绑定后必须保留最后绘制的 canvas"
        );
        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.mark_bind(node));
        let report = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(report.canvas_evaluated, 0, "解除绑定后不得再求值 canvas");
    }

    #[test]
    fn a_released_scope_detaches_a_stale_canvas_bind_without_panicking() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let scope = app.signal_scope();
        let width = app.signal_scoped(scope, 24.0f32);
        let node = canvas_node(&mut app, window, move |cx| {
            canvas_of_width(*cx.read(&width))
        });
        let _ = app.frame(window).expect("window").expect("warm frame");
        assert_eq!(canvas_width(&app, window, node), 24.0);
        app.release_scope(scope);
        set_canvas_layout_width(&mut app, window, node, 80.0);
        let _ = app
            .frame(window)
            .expect("window")
            .expect("stale-bind frame");
        assert_eq!(
            canvas_width(&app, window, node),
            24.0,
            "作用域释放后必须保留最后绘制的 canvas"
        );
        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.mark_bind(node));
        let report = refresh_styles(&mut app, window).expect("style pass");
        assert_eq!(
            report.canvas_evaluated, 0,
            "失效依赖的 canvas 绑定必须被引擎解除，不得再求值"
        );
    }

    #[test]
    fn clear_canvas_bind_reports_absent_binds() {
        let (_runtime, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let root = app.window(window).expect("window").tree().root();
        let plain = NodeBuilder::boxed()
            .build(app.window_mut(window).expect("window").tree_mut(), root)
            .expect("box");
        assert!(
            !app.clear_canvas_bind(window, plain),
            "无 canvas 绑定必须返回 false"
        );
        assert!(
            !app.clear_canvas_bind(crate::window::WindowId::for_test(999), plain),
            "未知窗口必须返回 false"
        );
    }

    #[test]
    fn a_bound_canvas_paints_its_post_layout_bounds_within_the_same_frame() {
        let mut app = crate::test_support::app::TestApp::new();
        let window = app.window_id();
        let node = {
            let w = app.app_mut().window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::canvas(crate::paint::canvas::Canvas::default())
                .layout_override(crate::math::LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(40.0),
                    px(40.0),
                ))
                .bind_canvas(|cx| canvas_of_width(cx.layout_bounds().size.width.value()))
                .build(w.tree_mut(), root)
                .expect("build")
        };
        let _ = app.drain().expect("frame");
        let rendered = app.rendered().expect("committed frame");
        let record = rendered
            .canvases
            .iter()
            .find(|record| record.node == node)
            .expect("canvas record");
        assert_eq!(
            record.canvas.bounds().size.width.value(),
            40.0,
            "首帧绘制必须使用布局后的 bounds"
        );

        set_canvas_layout_width(app.app_mut(), window, node, 80.0);
        let _ = app.drain().expect("resize frame");
        let rendered = app.rendered().expect("committed frame");
        let record = rendered
            .canvases
            .iter()
            .find(|record| record.node == node)
            .expect("canvas record");
        assert_eq!(
            record.canvas.bounds().size.width.value(),
            80.0,
            "resize 帧的绘制必须使用新 bounds，不能等下一次 hook"
        );
    }
}
