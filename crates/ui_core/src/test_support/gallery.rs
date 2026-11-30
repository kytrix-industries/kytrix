use crate::{
    app::App,
    event::Action,
    focus::{
        behavior::{FocusBehavior, FocusDelegate},
        scope::FocusScopeSpec,
    },
    interaction::ScrollConfig,
    layout::Axis,
    math::{LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{
        color::Color,
        style::{Clip, FocusRing, Style, StylePatch},
        style_builder::StyleBuilder,
    },
    popup::{Anchor, FocusPolicy, InitialFocus, PlacementSpec, PopupId, PopupSpec, RestoreFocus},
    text::TextStylePatch,
    window::WindowId,
};

pub struct FocusScene {
    pub stops: Vec<NodeId>,
    pub popup: Option<PopupId>,
    pub popup_stops: Vec<NodeId>,
    pub scrolled: Option<NodeId>,
    pub roving: Vec<NodeId>,
    pub surface: Option<NodeId>,
    pub delegate_host: Option<NodeId>,
    pub offscreen_row: Option<NodeId>,
}

fn ring() -> FocusRing {
    FocusRing::new(px(2.0), px(1.0), Color::BLACK)
}

fn ringed(builder: NodeBuilder) -> NodeBuilder {
    builder.bind_style(|_| StylePatch {
        focus_ring: Some(ring()),
        ..StylePatch::default()
    })
}

fn offset_style(origin: LogicalRect, size: LogicalSize) -> Style {
    StyleBuilder::new()
        .absolute()
        .left(origin.origin.x)
        .top(origin.origin.y)
        .size(size.width, size.height)
        .build()
}

fn absolute(rect: LogicalRect) -> Style {
    offset_style(rect, rect.size)
}

fn button(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    let tree = app.window_mut(window).expect("window").tree_mut();
    ringed(NodeBuilder::boxed())
        .style(absolute(rect))
        .focus(FocusBehavior::Tab)
        .on_click(Action::custom("gallery.focus"))
        .build(tree, parent)
        .expect("button")
}

fn row(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    let tree = app.window_mut(window).expect("window").tree_mut();
    ringed(NodeBuilder::boxed())
        .style(absolute(rect))
        .focus(FocusBehavior::Programmatic)
        .on_click(Action::custom("gallery.row"))
        .build(tree, parent)
        .expect("row")
}

fn tab(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    let tree = app.window_mut(window).expect("window").tree_mut();
    ringed(NodeBuilder::boxed())
        .style(absolute(rect))
        .focus(FocusBehavior::Programmatic)
        .on_click(Action::custom("gallery.tab"))
        .build(tree, parent)
        .expect("tab")
}

fn editable(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
) -> (NodeId, NodeId) {
    let tree = app.window_mut(window).expect("window").tree_mut();
    let host = ringed(NodeBuilder::boxed())
        .style(absolute(rect))
        .build(tree, parent)
        .expect("input host");
    let spec = crate::text_edit::EditableSpec {
        role: crate::a11y::A11yRole::TextInput,
        label: smol_str::SmolStr::new_static("input"),
        placeholder: smol_str::SmolStr::new_static(""),
        multiline: false,
        masked: false,
        readonly: false,
        disabled: false,
        max_length: None,
        submit: None,
        text_style: TextStylePatch::new(px(16.0)),
        caret_color: Color::BLACK,
        selection_color: Color::BLACK,
        placeholder_color: Some(Color::BLACK),
        composition_color: Color::BLACK,
    };
    let tree = app.window_mut(window).expect("window").tree_mut();
    let input = NodeBuilder::editable_text(spec)
        .style(offset_style(
            LogicalRect::new(px(4.0), px(4.0), px(0.0), px(0.0)),
            LogicalSize::new(px(152.0), px(24.0)),
        ))
        .build(tree, host)
        .expect("editable");
    tree.set_focus_delegate(host, FocusDelegate::Node(input))
        .expect("focus delegate");
    (input, host)
}

fn viewport(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
    content: LogicalSize,
) -> NodeId {
    let mut style = absolute(rect);
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let viewport = ringed(NodeBuilder::boxed())
        .style(style)
        .focus_scope(FocusScopeSpec {
            roving: Some(Axis::Y),
            trap: false,
            initial: InitialFocus::FirstFocusable,
            restore: RestoreFocus::Previous,
        })
        .focus(FocusBehavior::Tab)
        .build(tree, parent)
        .expect("viewport");
    let handle = app
        .make_scroll(window, viewport, ScrollConfig::default())
        .expect("scroll");
    app.set_scroll_content(&handle, content).expect("content");
    viewport
}

pub fn mount_gallery(app: &mut App, window: WindowId) -> FocusScene {
    let root = app.window(window).expect("window").tree().root();
    let mut stops = Vec::with_capacity(16);
    for index in 0..3 {
        stops.push(button(
            app,
            window,
            root,
            LogicalRect::new(px(10.0 + index as f32 * 90.0), px(8.0), px(80.0), px(24.0)),
        ));
    }
    let tabbar = {
        let tree = app.window_mut(window).expect("window").tree_mut();
        ringed(NodeBuilder::boxed())
            .style(absolute(LogicalRect::new(
                px(10.0),
                px(40.0),
                px(280.0),
                px(24.0),
            )))
            .focus_scope(FocusScopeSpec {
                roving: Some(Axis::X),
                trap: false,
                initial: InitialFocus::FirstFocusable,
                restore: RestoreFocus::Previous,
            })
            .focus(FocusBehavior::Tab)
            .build(tree, root)
            .expect("tabbar")
    };
    for index in 0..3 {
        stops.push(tab(
            app,
            window,
            tabbar,
            LogicalRect::new(px(index as f32 * 90.0), px(0.0), px(80.0), px(24.0)),
        ));
    }
    let viewport = viewport(
        app,
        window,
        root,
        LogicalRect::new(px(10.0), px(80.0), px(200.0), px(120.0)),
        LogicalSize::new(px(200.0), px(24.0 * 8.0)),
    );
    let mut rows = Vec::with_capacity(8);
    for index in 0..8 {
        let node = row(
            app,
            window,
            viewport,
            LogicalRect::new(px(0.0), px(index as f32 * 24.0), px(200.0), px(24.0)),
        );
        rows.push(node);
        stops.push(node);
    }
    stops.push(tabbar);
    stops.push(viewport);
    let (input, delegate_host) = editable(
        app,
        window,
        root,
        LogicalRect::new(px(230.0), px(80.0), px(160.0), px(32.0)),
    );
    stops.push(input);
    let (popup, popup_stops, surface) = open_dialog(app, window);
    FocusScene {
        stops,
        popup: Some(popup),
        popup_stops,
        scrolled: Some(viewport),
        roving: vec![tabbar, viewport],
        surface: Some(surface),
        delegate_host: Some(delegate_host),
        offscreen_row: Some(rows[7]),
    }
}

fn open_dialog(app: &mut App, window: WindowId) -> (PopupId, Vec<NodeId>, NodeId) {
    let root = app.window(window).expect("window").tree().root();
    let anchor = button(
        app,
        window,
        root,
        LogicalRect::new(px(230.0), px(140.0), px(80.0), px(24.0)),
    );
    let mut spec = PopupSpec::new(Anchor::Node { node: anchor }, PlacementSpec::default());
    spec.opener = Some(anchor);
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::FirstFocusable,
    };
    let mut surface = None;
    let mut stops = Vec::with_capacity(3);
    let id = app
        .open_popup(
            window,
            spec,
            |app, window, content| {
                let panel = {
                    let tree = app.window_mut(window).expect("window").tree_mut();
                    ringed(NodeBuilder::boxed())
                        .style(StyleBuilder::new().size(px(240.0), px(96.0)).build())
                        .focus(FocusBehavior::Programmatic)
                        .build(tree, content)?
                };
                surface = Some(panel);
                stops.push(panel);
                for index in 0..2 {
                    stops.push(button(
                        app,
                        window,
                        panel,
                        LogicalRect::new(
                            px(16.0 + index as f32 * 96.0),
                            px(16.0),
                            px(80.0),
                            px(24.0),
                        ),
                    ));
                }
                Ok(())
            },
            None,
        )
        .expect("dialog");
    (id, stops, surface.expect("dialog surface"))
}

pub fn mount_main_window(app: &mut App, window: WindowId) -> FocusScene {
    let root = app.window(window).expect("window").tree().root();
    let mut stops = Vec::with_capacity(16);
    for index in 0..2 {
        stops.push(button(
            app,
            window,
            root,
            LogicalRect::new(px(10.0 + index as f32 * 90.0), px(8.0), px(80.0), px(24.0)),
        ));
    }
    let viewport = viewport(
        app,
        window,
        root,
        LogicalRect::new(px(10.0), px(40.0), px(160.0), px(200.0)),
        LogicalSize::new(px(160.0), px(24.0 * 12.0)),
    );
    for index in 0..12 {
        stops.push(row(
            app,
            window,
            viewport,
            LogicalRect::new(px(0.0), px(index as f32 * 24.0), px(160.0), px(24.0)),
        ));
    }
    stops.push(viewport);
    let (input, delegate_host) = editable(
        app,
        window,
        root,
        LogicalRect::new(px(190.0), px(40.0), px(200.0), px(32.0)),
    );
    stops.push(input);
    stops.push(button(
        app,
        window,
        root,
        LogicalRect::new(px(190.0), px(240.0), px(80.0), px(24.0)),
    ));
    FocusScene {
        stops,
        popup: None,
        popup_stops: Vec::new(),
        scrolled: Some(viewport),
        roving: vec![viewport],
        surface: None,
        delegate_host: Some(delegate_host),
        offscreen_row: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{FocusScene, mount_gallery, mount_main_window};
    use crate::{
        interaction::ScrollHandle, math::px, test_support::app::TestApp, window::WindowId,
    };

    fn settle(app: &mut TestApp) {
        for _ in 0..3 {
            let _ = app.drain().expect("frame");
        }
    }

    fn assert_empty(app: &TestApp, window: WindowId, what: &str) {
        let diagnostics = app.app().focus_diagnostics(window);
        assert!(
            diagnostics.is_empty(),
            "{what} 的焦点诊断必须为空：{diagnostics:?}"
        );
    }

    fn assert_covers_focus_diagnostic_shapes(app: &TestApp, window: WindowId, scene: &FocusScene) {
        let tree = app.app().window(window).expect("window").tree();
        assert!(
            !scene.roving.is_empty(),
            "场景必须包含 roving 作用域节点，诊断扫描才能覆盖该形态"
        );
        for node in &scene.roving {
            assert!(
                tree.get(*node)
                    .expect("scope")
                    .focus_scope()
                    .is_some_and(|state| state.spec.roving.is_some()),
                "roving 停靠点必须真的是声明的作用域"
            );
            assert!(
                scene.stops.contains(node),
                "roving 作用域节点自身必须进停靠点列表"
            );
        }
        let host = scene.delegate_host.expect("场景必须包含 delegate 宿主");
        assert!(
            tree.get(host).expect("host").focus_delegate().is_some(),
            "delegate 宿主必须声明焦点代理"
        );
        if let Some(surface) = scene.surface {
            assert!(
                scene.popup_stops.contains(&surface),
                "popup surface 自身必须进弹窗停靠点列表"
            );
        } else {
            assert!(
                scene.popup_stops.is_empty(),
                "无弹窗的场景不得伪造弹窗停靠点"
            );
        }
    }

    #[test]
    fn gallery_focus_diagnostics_is_empty() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let scene = mount_gallery(app.app_mut(), window);
        settle(&mut app);
        assert_covers_focus_diagnostic_shapes(&app, window, &scene);
        assert_empty(&app, window, "gallery");

        for node in scene.popup_stops.iter().copied() {
            if app.app().focus(window).node != Some(node) {
                assert!(
                    app.app_mut().set_focus(window, Some(node)),
                    "弹窗内停靠点必须可聚焦"
                );
            }
            let _ = app.drain().expect("focus frame");
            assert_empty(&app, window, "gallery 弹窗");
        }
        if let Some(popup) = scene.popup {
            app.app_mut().close_popup(popup).expect("close dialog");
        }
        settle(&mut app);

        for node in scene.stops.iter().copied() {
            if app.app().focus(window).node != Some(node) {
                assert!(
                    app.app_mut().set_focus(window, Some(node)),
                    "gallery 停靠点必须可聚焦"
                );
            }
            let _ = app.drain().expect("focus frame");
            assert_empty(&app, window, "gallery 主场景");
        }
    }

    #[test]
    fn focusing_an_offscreen_row_scrolls_it_into_view() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let scene = mount_gallery(app.app_mut(), window);
        settle(&mut app);
        let popup = scene.popup.expect("dialog");
        app.app_mut().close_popup(popup).expect("close dialog");
        settle(&mut app);
        let viewport = scene.scrolled.expect("viewport");
        let handle = ScrollHandle::new(window, viewport);
        let row = scene.offscreen_row.expect("offscreen row");
        let before = app
            .app()
            .scroll_state(&handle)
            .expect("scroll state")
            .offset;
        assert_eq!(before.y, px(0.0), "初始滚动位置为 0");

        assert!(app.app_mut().set_focus(window, Some(row)));

        let after = app
            .app()
            .scroll_state(&handle)
            .expect("scroll state")
            .offset;
        assert!(
            after.y > before.y,
            "焦点变化必须在 apply 内把行滚入视口（同帧）：before={before:?} after={after:?}"
        );
        assert!(
            app.drain().expect("reveal frame").rendered,
            "reveal 帧必须真的出帧"
        );
        assert!(
            !app.drain().expect("settle frame").rendered,
            "reveal 之后稳态必须 Idle"
        );
        assert_empty(&app, window, "reveal 后 gallery");
    }

    #[test]
    fn main_window_focus_diagnostics_is_empty() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let scene = mount_main_window(app.app_mut(), window);
        settle(&mut app);
        assert_covers_focus_diagnostic_shapes(&app, window, &scene);
        assert_empty(&app, window, "主窗口");

        for node in scene.stops.iter().copied() {
            assert!(
                app.app_mut().set_focus(window, Some(node)),
                "主窗口停靠点必须可聚焦"
            );
            let _ = app.drain().expect("focus frame");
            assert_empty(&app, window, "主窗口");
        }
    }
}
