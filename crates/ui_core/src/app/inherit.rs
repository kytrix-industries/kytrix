use super::App;
use crate::{node::tree::style::StyleResolveStats, window::WindowId};

pub(crate) fn last_style_resolve(app: &App, window: WindowId) -> Option<StyleResolveStats> {
    app.window_set
        .windows
        .get(&window)
        .map(|target| target.tree().style_resolve_stats())
}

pub(crate) fn resolve(app: &mut App, window: WindowId) -> Option<StyleResolveStats> {
    let target = app.window_set.windows.get_mut(&window)?;
    let tree = target.tree_mut();
    let stats = tree.resolve_styles();
    if stats.paint_marked > 0 || stats.text_marked > 0 || stats.a11y_marked > 0 {
        app.wake();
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

    fn set_root_patch(app: &mut TestApp, window: crate::window::WindowId, patch: StylePatch) {
        {
            let target = app.app_mut().window_mut(window).expect("window");
            let root = target.tree().root();
            target.tree_mut().set_style_patch(root, patch);
            target.tree_mut().mark_paint(root);
        }
        app.app_mut().wake();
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

        set_root_patch(
            &mut app,
            window,
            StylePatch {
                text: TextStylePatch {
                    size: Some(px(20.0)),
                    ..TextStylePatch::default()
                },
                ..StylePatch::default()
            },
        );
        let record = app.drain().expect("reshape frame");
        let shaped = record.stats.text.map_or(0, |report| report.shaped);
        assert!(shaped > 0, "继承字号变化必须触发重整形（shaped={shaped}）");
        let large = text_width(&app, text);
        assert!(
            large > small * 1.3,
            "继承字号 14→20 后文本宽度必须变宽：{small} → {large}"
        );

        set_root_patch(
            &mut app,
            window,
            StylePatch {
                foreground: Some(Color::WHITE),
                ..StylePatch::default()
            },
        );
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

    fn rgb(r: f32, g: f32, b: f32) -> Color {
        Color::Srgb {
            r,
            g,
            b,
            alpha: 1.0,
        }
    }

    fn text_colors(app: &TestApp, window: crate::window::WindowId, text: NodeId) -> Vec<Color> {
        chunk_colors(app.app().window(window).expect("window").tree(), text)
    }

    fn root_foreground(app: &mut TestApp, window: crate::window::WindowId, color: Option<Color>) {
        set_root_patch(
            app,
            window,
            StylePatch {
                foreground: color,
                ..StylePatch::default()
            },
        );
    }

    #[test]
    fn an_explicit_content_color_wins_over_the_inherited_foreground() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let declared = rgb(0.9, 0.1, 0.1);
        let text = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            NodeBuilder::text(
                "colored",
                TextStylePatch::new(px(14.0)).with_color(declared),
            )
            .build(tree, root)
            .expect("text")
        };
        app.drain().expect("warm frame");
        root_foreground(&mut app, window, Some(Color::WHITE));
        app.drain().expect("paint frame");
        let colors = text_colors(&app, window, text);
        assert!(!colors.is_empty(), "文本必须发射字形");
        assert!(
            colors.iter().all(|color| *color == declared),
            "显式 content 色必须压过继承 foreground：{colors:?}"
        );
    }

    #[test]
    fn a_bold_run_without_explicit_color_inherits_the_foreground() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let text = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            NodeBuilder::text("bold text", TextStylePatch::new(px(14.0)))
                .runs([crate::text::TextRun::new(
                    0..4,
                    TextStylePatch::new(px(14.0)).with_weight(700),
                )])
                .build(tree, root)
                .expect("text")
        };
        app.drain().expect("warm frame");
        root_foreground(&mut app, window, Some(Color::WHITE));
        app.drain().expect("paint frame");
        let colors = text_colors(&app, window, text);
        assert!(!colors.is_empty(), "文本必须发射字形");
        assert!(
            colors.iter().all(|color| *color == Color::WHITE),
            "只改字重的 run 没有显式色，必须继承 foreground：{colors:?}"
        );
    }

    #[test]
    fn clearing_an_explicit_content_color_falls_back_to_the_inherited_foreground() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let declared = rgb(0.9, 0.1, 0.1);
        let text = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            NodeBuilder::text(
                "colored",
                TextStylePatch::new(px(14.0)).with_color(declared),
            )
            .build(tree, root)
            .expect("text")
        };
        app.drain().expect("warm frame");
        root_foreground(&mut app, window, Some(Color::WHITE));
        app.drain().expect("paint frame");
        assert!(
            text_colors(&app, window, text)
                .iter()
                .all(|color| *color == declared),
            "前置：显式色优先"
        );

        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_text_content(
                text,
                crate::text::TextContent::new("colored", TextStylePatch::new(px(14.0))),
            );
        app.app_mut()
            .request_node_repaint(window, text)
            .expect("repaint request");
        app.drain().expect("recolor frame");
        let colors = text_colors(&app, window, text);
        assert!(!colors.is_empty(), "文本必须重新发射字形");
        assert!(
            colors.iter().all(|color| *color == Color::WHITE),
            "清掉显式色后必须回落到继承 foreground：{colors:?}"
        );
    }

    #[test]
    fn a_foreground_change_refreshes_run_headers_without_freezing_the_text_color() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let text = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            NodeBuilder::text("plain", TextStylePatch::new(px(14.0)))
                .build(tree, root)
                .expect("text")
        };
        app.drain().expect("warm frame");
        let initial = text_colors(&app, window, text);
        assert!(
            initial.iter().all(|color| *color == Color::BLACK),
            "无显式色、无继承 foreground 时字形为黑：{initial:?}"
        );

        root_foreground(&mut app, window, Some(Color::WHITE));
        app.drain().expect("white frame");
        assert!(
            text_colors(&app, window, text)
                .iter()
                .all(|color| *color == Color::WHITE),
            "继承 foreground 必须染色字形"
        );

        root_foreground(&mut app, window, Some(rgb(0.1, 0.7, 0.2)));
        app.drain().expect("green frame");
        assert!(
            text_colors(&app, window, text)
                .iter()
                .all(|color| *color == rgb(0.1, 0.7, 0.2)),
            "foreground 再变化必须继续跟随（run_headers 不得冻结历史色）"
        );

        root_foreground(&mut app, window, None);
        app.drain().expect("restore frame");
        assert!(
            text_colors(&app, window, text)
                .iter()
                .all(|color| *color == Color::BLACK),
            "撤掉 foreground 后必须回到黑色默认"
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

    #[test]
    fn inherited_font_size_drives_caret_hit_and_selection_geometry() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let text = {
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
            NodeBuilder::text("Wide text", TextStylePatch::default())
                .build(tree, container)
                .expect("text")
        };
        app.drain().expect("warm frame");
        let small = text_width(&app, text);

        set_root_patch(
            &mut app,
            window,
            StylePatch {
                text: TextStylePatch {
                    size: Some(px(20.0)),
                    ..TextStylePatch::default()
                },
                ..StylePatch::default()
            },
        );
        app.drain().expect("inherited size frame");
        let large = text_width(&app, text);
        assert!(
            large > small * 1.3,
            "继承字号 14→20 后文本宽度必须变宽：{small} → {large}"
        );

        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            tree.text_slot(text)
                .expect("text slot")
                .explicit_style()
                .size,
            px(20.0),
            "生效样式必须记录祖先字号"
        );
        let caret0 = tree
            .text_caret_rect(text, 0)
            .expect("祖先字号下 caret 必须可查询（不得因原始样式校验而失败）");
        let caret4 = tree.text_caret_rect(text, 4).expect("caret4");
        assert!(
            caret4.origin.x > caret0.origin.x + px(5.0),
            "生效字号下的字符 advance 必须变宽：{caret0:?} vs {caret4:?}"
        );
        assert!(caret0.size.height >= px(16.0), "{caret0:?}");
        let hit = tree
            .text_byte_index_at(
                text,
                crate::math::LogicalPoint::new(
                    caret0.origin.x + px(1.0),
                    caret0.origin.y + px(1.0),
                ),
            )
            .expect("祖先字号下命中必须可查询");
        assert_eq!(hit, 0);
        let selection = tree
            .text_selection_rects(text, 0, 4)
            .expect("祖先字号下选区必须可查询");
        assert!(!selection.is_empty());
        assert!(selection[0].size.width > px(0.0), "{selection:?}");
    }

    #[test]
    fn reparenting_a_text_subtree_reshapes_with_the_new_parent_style() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let (small, large, narrow, text) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let root = tree.root();
            let small = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .size(px(400.0), px(60.0))
                        .build(),
                )
                .build(tree, root)
                .expect("small container");
            let large = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(80.0))
                        .size(px(400.0), px(60.0))
                        .build(),
                )
                .build(tree, root)
                .expect("large container");
            let narrow = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(160.0))
                        .size(px(60.0), px(160.0))
                        .build(),
                )
                .build(tree, root)
                .expect("narrow container");
            let text = NodeBuilder::text("Wide text wraps here", TextStylePatch::default())
                .build(tree, small)
                .expect("text");
            let _ = tree.set_style_patch_for_test(
                small,
                StylePatch {
                    text: TextStylePatch {
                        size: Some(px(14.0)),
                        ..TextStylePatch::default()
                    },
                    ..StylePatch::default()
                },
            );
            let _ = tree.set_style_patch_for_test(
                large,
                StylePatch {
                    text: TextStylePatch {
                        size: Some(px(20.0)),
                        ..TextStylePatch::default()
                    },
                    ..StylePatch::default()
                },
            );
            (small, large, narrow, text)
        };
        let _ = small;
        app.drain().expect("warm frame");
        let before = text_width(&app, text);

        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            tree.append_child(large, text).expect("重挂文本节点");
        }
        app.app_mut().wake();
        let record = app.drain().expect("reparent frame");
        assert!(
            record.stats.text.is_some_and(|report| report.shaped > 0),
            "重挂到新父节点后必须重新塑形（report: {:?}）",
            record.stats.text
        );
        let after = text_width(&app, text);
        assert!(
            after > before * 1.3,
            "换父字号 14→20 后文本必须变宽：{before} → {after}"
        );
        assert_eq!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .text_slot(text)
                .expect("text slot")
                .explicit_style()
                .size,
            px(20.0),
            "生效样式必须来自新父节点"
        );

        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            tree.append_child(narrow, text).expect("重挂到窄父节点");
        }
        app.app_mut().wake();
        let _ = app.drain().expect("rewrap frame");
        let line = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .text_line(text)
            .expect("文本行");
        assert!(
            line.lines.len() > 1,
            "重挂到窄父节点后必须重新换行（实际 {} 行）",
            line.lines.len()
        );
    }
}
