use smallvec::SmallVec;

use super::{App, StylePassReport};
use crate::{
    event::{Action, KeyBinding, KeyCode, Modifiers},
    focus::visible,
    interaction::{ActionCtx, InteractionSubscription, style},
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

pub(crate) fn on_action(
    app: &mut App,
    action: Action,
    handler: impl FnMut(&mut ActionCtx<'_>) + 'static,
) {
    app.handlers.insert(action, Box::new(handler));
}

pub(crate) fn off_action(app: &mut App, action: &Action) -> bool {
    app.handlers.remove(action).is_some()
}

#[cfg(feature = "test-support")]
pub(crate) fn has_action_handler(app: &App, action: &Action) -> bool {
    app.handlers.contains_key(action)
}

#[cfg(feature = "test-support")]
pub(crate) fn scoped_binding_count(
    app: &App,
    window: WindowId,
    scope: crate::node::id::NodeId,
) -> usize {
    app.scoped_bindings
        .iter()
        .filter(|binding| binding.window == window && binding.scope == scope)
        .count()
}

pub(crate) fn bind_key(app: &mut App, binding: KeyBinding) {
    app.bindings.retain(|existing| {
        !(existing.key == binding.key && existing.modifiers == binding.modifiers)
    });
    app.bindings.push(binding);
}

pub(crate) fn bind_key_scoped(
    app: &mut App,
    window: crate::window::WindowId,
    scope: crate::node::id::NodeId,
    binding: KeyBinding,
) -> Result<(), crate::error::EngineError> {
    use crate::error::EngineError;
    let Some(target) = app.windows.get(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target.tree().get(scope)?;
    app.scoped_bindings.retain(|existing| {
        !(existing.window == window
            && existing.scope == scope
            && existing.binding.key == binding.key
            && existing.binding.modifiers == binding.modifiers)
    });
    app.scoped_bindings.push(super::ScopedKeyBinding {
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
    let before = app.scoped_bindings.len();
    app.scoped_bindings.retain(|existing| {
        !(existing.window == window
            && existing.scope == scope
            && existing.binding.key == key
            && existing.binding.modifiers == modifiers)
    });
    app.scoped_bindings.len() != before
}

pub(crate) fn unbind_scope_keys(
    app: &mut App,
    window: crate::window::WindowId,
    scope: crate::node::id::NodeId,
) -> usize {
    let before = app.scoped_bindings.len();
    app.scoped_bindings
        .retain(|existing| !(existing.window == window && existing.scope == scope));
    before - app.scoped_bindings.len()
}

pub(crate) fn unbind_key(app: &mut App, key: KeyCode, modifiers: Modifiers) -> bool {
    let before = app.bindings.len();
    app.bindings
        .retain(|binding| !(binding.key == key && binding.modifiers == modifiers));
    app.bindings.len() != before
}

pub(crate) fn refresh_styles(app: &mut App, window: WindowId) -> Option<StylePassReport> {
    let App {
        store,
        graph,
        windows,
        text,
        ..
    } = app;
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
        let mut bind_style = tree.take_bind_style(node);
        let mut bind_text = tree.take_bind_text(node);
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
                    let (patch, tracker) =
                        read_channel(values, focus, interaction, tracker, |ctx| compute(ctx));
                    evaluated += 1;
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    tree.set_style_patch(node, patch);
                }
                BindChannel::Text => {
                    let Some(bind) = bind_text.as_ref() else {
                        clear_channel(tree, graph, window, node, channel);
                        continue;
                    };
                    let (value, tracker) =
                        read_channel(values, focus, interaction, tracker, |ctx| bind(ctx));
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
                    let (value, tracker) =
                        read_channel(values, focus, interaction, tracker, |ctx| bind(ctx));
                    follow_up |= commit_channel(tree, graph, window, node, channel, tracker);
                    let _ = crate::a11y::tree::write_a11y_patch(tree, node, value);
                }
            }
        }
        if let Some(compute) = bind_style.take() {
            tree.put_bind_style(node, compute);
        }
        if let Some(bind) = bind_text.take() {
            tree.put_bind_text(node, bind);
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
    })
}

fn bind_channels(flags: DirtyFlags) -> SmallVec<[BindChannel; 3]> {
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
    mut tracker: ReadTracker,
    read: impl FnOnce(&mut ReadCtx<'_>) -> T,
) -> (T, ReadTracker) {
    let value = {
        let mut ctx = ReadCtx::new(values, focus, interaction, &mut tracker);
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
    let App { graph, windows, .. } = app;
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
        app.request_frame();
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
}
