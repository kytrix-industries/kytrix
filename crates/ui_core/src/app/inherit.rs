use super::App;
use crate::{node::tree::style::StyleResolveStats, paint::style::StylePatch, window::WindowId};

pub(crate) fn set_root_style(
    app: &mut App,
    window: WindowId,
    patch: StylePatch,
) -> Result<(), crate::error::EngineError> {
    let target = app
        .windows
        .get_mut(&window)
        .ok_or(crate::error::EngineError::UnknownWindow { window })?;
    let tree = target.tree_mut();
    let root = tree.root();
    tree.set_style_patch(root, patch);
    tree.mark_paint(root);
    app.request_frame();
    Ok(())
}

pub(crate) fn last_style_resolve(app: &App, window: WindowId) -> Option<StyleResolveStats> {
    app.windows
        .get(&window)
        .map(|target| target.tree().style_resolve_stats())
}

pub(crate) fn resolve(app: &mut App, window: WindowId) -> Option<StyleResolveStats> {
    let target = app.windows.get_mut(&window)?;
    let tree = target.tree_mut();
    let stats = tree.resolve_styles();
    if stats.paint_marked > 0 || stats.text_marked > 0 || stats.a11y_marked > 0 {
        app.request_frame();
    }
    Some(stats)
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use crate::{
        a11y::A11yRole,
        math::{LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        paint::{color::Color, primitive::Primitive, style::StylePatch},
        test_support::app::TestApp,
        text::TextStylePatch,
    };

    fn chunk_colors(tree: &NodeTree, node: NodeId) -> Vec<Color> {
        let mut colors = Vec::new();
        for index in 0..tree.chunk_count(node) {
            let Some(chunk) = tree.chunk_at(node, index) else {
                continue;
            };
            let Some(primitives) = tree.chunks.chunk_primitives(chunk) else {
                continue;
            };
            for primitive in primitives {
                if let Primitive::GlyphRun(run) = primitive {
                    colors.push(run.color);
                }
            }
        }
        colors
    }

    fn text_width(app: &TestApp, node: NodeId) -> f32 {
        app.probe()
            .bounds(node)
            .expect("text bounds")
            .size
            .width
            .value()
    }

    #[test]
    fn inherited_font_size_reshapes_text_and_root_foreground_tints_it() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let (container, text) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            let container = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .size(px(400.0), px(200.0))
                        .build(),
                )
                .build(tree, root)
                .expect("container");
            let text = NodeBuilder::text("Wide text", TextStylePatch::default())
                .build(tree, container)
                .expect("text");
            (container, text)
        };
        let _ = container;
        app.drain().expect("warm frame");
        let small = text_width(&app, text);

        app.app_mut()
            .set_root_style(
                window,
                StylePatch {
                    text: TextStylePatch {
                        size: Some(px(20.0)),
                        ..TextStylePatch::default()
                    },
                    ..StylePatch::default()
                },
            )
            .expect("root style");
        let record = app.drain().expect("reshape frame");
        let shaped = record.stats.text.map_or(0, |report| report.shaped);
        assert!(shaped > 0, "继承字号变化必须触发重整形（shaped={shaped}）");
        let large = text_width(&app, text);
        assert!(
            large > small * 1.3,
            "继承字号 14→20 后文本宽度必须变宽：{small} → {large}"
        );

        app.app_mut()
            .set_root_style(
                window,
                StylePatch {
                    foreground: Some(Color::WHITE),
                    ..StylePatch::default()
                },
            )
            .expect("root foreground");
        app.drain().expect("paint frame");
        let colors = chunk_colors(app.app().window(window).expect("window").tree(), text);
        assert_eq!(
            colors,
            vec![Color::WHITE; colors.len()],
            "根 foreground 必须继承到文本字形色"
        );
    }

    #[test]
    fn inherited_visibility_hides_descendants_in_the_a11y_projection() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let window = app.window_id();
        let (container, child) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            let container = NodeBuilder::boxed()
                .a11y(crate::a11y::A11yOverride {
                    role: Some(A11yRole::Group),
                    ..crate::a11y::A11yOverride::default()
                })
                .build(tree, root)
                .expect("container");
            let child = NodeBuilder::boxed()
                .a11y(crate::a11y::A11yOverride {
                    role: Some(A11yRole::Button),
                    label: Some(smol_str::SmolStr::new_static("child")),
                    ..crate::a11y::A11yOverride::default()
                })
                .build(tree, container)
                .expect("child");
            (container, child)
        };
        app.drain().expect("a11y warm");
        let visible = app
            .a11y()
            .and_then(|snapshot| snapshot.node_for(child))
            .is_some_and(|node| !node.hidden);
        assert!(visible, "前置：子节点在 a11y 中可见");

        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(
                container,
                StylePatch {
                    visible: Some(false),
                    ..StylePatch::default()
                },
            );
        app.drain().expect("hidden a11y frame");
        let hidden = app
            .a11y()
            .and_then(|snapshot| snapshot.node_for(child))
            .is_none_or(|node| node.hidden);
        assert!(hidden, "祖先 visible=false 必须在 a11y 投影中隐藏后代");
    }

    #[test]
    fn an_explicitly_visible_descendant_stays_visible_in_the_a11y_projection() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let window = app.window_id();
        let (container, revived) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            let container = NodeBuilder::boxed()
                .a11y(crate::a11y::A11yOverride {
                    role: Some(A11yRole::Group),
                    ..crate::a11y::A11yOverride::default()
                })
                .build(tree, root)
                .expect("container");
            let revived = NodeBuilder::boxed()
                .a11y(crate::a11y::A11yOverride {
                    role: Some(A11yRole::Button),
                    label: Some(smol_str::SmolStr::new_static("revived")),
                    ..crate::a11y::A11yOverride::default()
                })
                .build(tree, container)
                .expect("revived");
            (container, revived)
        };
        app.drain().expect("a11y warm");
        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            tree.set_style_patch(
                container,
                StylePatch {
                    visible: Some(false),
                    ..StylePatch::default()
                },
            );
            tree.set_style_patch(
                revived,
                StylePatch {
                    visible: Some(true),
                    ..StylePatch::default()
                },
            );
        }
        app.drain().expect("hidden a11y frame");
        let container_hidden = app
            .a11y()
            .and_then(|snapshot| snapshot.node_for(container))
            .is_none_or(|node| node.hidden);
        assert!(container_hidden, "容器自身必须隐藏");
        let revived_visible = app
            .a11y()
            .and_then(|snapshot| snapshot.node_for(revived))
            .is_some_and(|node| !node.hidden);
        assert!(
            revived_visible,
            "显式 visible=true 的后代必须在 a11y 投影中复活"
        );
    }

    #[test]
    fn e14_style_resolve_marks_only_foreground_consumers() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let consumers = 800;
        let (container, texts) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            let container = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .size(px(800.0), px(600.0))
                        .build(),
                )
                .build(tree, root)
                .expect("container");
            let mut texts = Vec::with_capacity(consumers + 4000);
            for index in 0..4000usize {
                let x = (index % 8) as f32 * 96.0;
                let y = (index / 8) as f32 * 12.0;
                let node = if index < consumers {
                    NodeBuilder::text(
                        smol_str::SmolStr::new_static("consumer"),
                        TextStylePatch::new(px(9.0)),
                    )
                } else {
                    NodeBuilder::boxed()
                };
                let node = node
                    .layout_override(LogicalRect::new(px(x), px(y), px(94.0), px(11.0)))
                    .build(tree, container)
                    .expect("node");
                if index < consumers {
                    texts.push(node);
                }
            }
            (container, texts)
        };
        app.drain().expect("warm frame");

        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        tree.set_style_patch(
            container,
            StylePatch {
                foreground: Some(Color::WHITE),
                ..StylePatch::default()
            },
        );
        let stats = tree.resolve_styles();
        assert_eq!(stats.resolved_nodes, 1);
        assert_eq!(
            stats.paint_marked, consumers,
            "只有 800 个文本消费者需要重发射（4000 个纯容器不参与）"
        );
        assert_eq!(stats.text_marked, 0, "foreground 不得 reshape");
        let painted = tree.take_paint_work();
        assert_eq!(painted.len(), consumers);
        for text in texts {
            assert!(painted.contains(&text));
        }
        println!("E14 style resolve: {stats:?}");
    }
}
