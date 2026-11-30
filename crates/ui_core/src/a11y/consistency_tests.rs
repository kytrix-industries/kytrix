use smol_str::SmolStr;

use crate::{
    a11y::{A11yAction, A11yOverride, A11yRole, A11yTreeSnapshot},
    app::App,
    event::Action,
    focus::behavior::{FocusBehavior, FocusDelegate},
    node::{builder::NodeBuilder, id::NodeId},
    paint::style::StylePatch,
    test_support::app::TestApp,
    window::WindowId,
};

fn window(app: &TestApp) -> WindowId {
    app.window_id()
}

fn mount(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    role: A11yRole,
    label: &'static str,
    focus: FocusBehavior,
) -> NodeId {
    let tree = app.window_mut(window).expect("window").tree_mut();
    NodeBuilder::boxed()
        .a11y(A11yOverride {
            role: Some(role),
            label: Some(SmolStr::new_static(label)),
            ..A11yOverride::default()
        })
        .on_click(Action::custom("consistency.activate"))
        .focus(focus)
        .build(tree, parent)
        .expect("mount")
}

fn mount_editable(app: &mut App, window: WindowId, parent: NodeId) -> NodeId {
    use crate::{a11y::A11yRole, math::px, paint::color::Color, text::TextStylePatch};
    let node = NodeBuilder::editable_text(crate::text_edit::EditableSpec {
        role: A11yRole::TextInput,
        label: SmolStr::new_static("输入"),
        placeholder: SmolStr::new_static(""),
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
    })
    .build(app.window_mut(window).expect("window").tree_mut(), parent)
    .expect("editable");
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            node,
            StylePatch {
                interactive: Some(true),
                ..StylePatch::default()
            },
        );
    node
}

fn hide(app: &mut App, window: WindowId, node: NodeId) {
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
}

fn full_a11y(app: &mut TestApp) -> A11yTreeSnapshot {
    let window = window(app);
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .a11y_force_full();
    let _ = app.drain().expect("frame");
    app.assert_a11y_contract();
    app.a11y().expect("a11y delivery").clone()
}

#[test]
fn every_a11y_focus_target_is_accepted_by_the_focus_system() {
    let mut app = TestApp::new();
    app.enable_a11y_capture();
    let window = window(&app);
    let root = app.app().window(window).expect("window").tree().root();
    let tab = mount(
        app.app_mut(),
        window,
        root,
        A11yRole::Button,
        "确定",
        FocusBehavior::Tab,
    );
    let programmatic = mount(
        app.app_mut(),
        window,
        root,
        A11yRole::GenericContainer,
        "工具栏",
        FocusBehavior::Programmatic,
    );
    let editable = mount_editable(app.app_mut(), window, root);
    let plain = mount(
        app.app_mut(),
        window,
        root,
        A11yRole::Label,
        "说明",
        FocusBehavior::Never,
    );
    let hidden = mount(
        app.app_mut(),
        window,
        root,
        A11yRole::Button,
        "隐藏",
        FocusBehavior::Tab,
    );
    hide(app.app_mut(), window, hidden);
    let disabled_parent = NodeBuilder::boxed()
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("disabled parent");
    let disabled_child = mount(
        app.app_mut(),
        window,
        disabled_parent,
        A11yRole::Button,
        "禁用",
        FocusBehavior::Tab,
    );
    let _ = app
        .app_mut()
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            disabled_parent,
            StylePatch {
                interactive: Some(false),
                ..StylePatch::default()
            },
        );
    let shell = NodeBuilder::boxed()
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("delegate shell");
    let delegate_target = mount(
        app.app_mut(),
        window,
        shell,
        A11yRole::Button,
        "代理目标",
        FocusBehavior::Programmatic,
    );
    app.app_mut()
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_focus_delegate(shell, FocusDelegate::Node(delegate_target))
        .expect("delegate");

    let snapshot = full_a11y(&mut app);
    let advertised: Vec<NodeId> = snapshot
        .nodes()
        .iter()
        .filter(|record| record.actions.contains(&A11yAction::Focus))
        .map(|record| record.engine)
        .collect();
    for node in [tab, programmatic, editable, delegate_target] {
        assert!(
            advertised.contains(&node),
            "可聚焦控件 {node:?} 必须向 AT 宣告 Focus 动作：{advertised:?}"
        );
    }
    for node in [plain, hidden, disabled_parent, disabled_child] {
        assert!(
            !advertised.contains(&node),
            "不可聚焦节点 {node:?} 不得宣告 Focus 动作：{advertised:?}"
        );
    }
    for node in advertised {
        let _ = app.app_mut().set_focus(window, None);
        assert!(
            app.app_mut().set_focus(window, Some(node)),
            "a11y 宣告可聚焦的 {node:?} 必须被焦点系统接受"
        );
    }
}
