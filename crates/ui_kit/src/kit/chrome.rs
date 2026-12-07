use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    app::App,
    error::EngineError,
    interaction::ActionCtx,
    math::{LogicalPx, px},
    node::id::NodeId,
    paint::{color::Color, style::StylePatch},
    window::WindowId,
};

use crate::{
    kit::{
        icon::IconKind,
        interactive::{Interactive, RolePalette, StateColor, StateRoles, mount_dynamic_icon},
    },
    theme::{components::InteractiveVariant, handle::ThemeHandle, role::Role},
};

const CHROME_SIZE: LogicalPx = px(24.0);

const CHROME_ICON_SIZE: LogicalPx = px(16.0);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ChromeAccent {
    #[default]
    Brand,
    Fixed(Color),
}

type Content = dyn Fn(&mut App, WindowId, NodeId) -> Result<(), EngineError>;

#[derive(Clone)]
pub struct ChromeButton {
    interactive: Interactive,
    icon: Option<IconKind>,
    accent: ChromeAccent,
    label: Option<SmolStr>,
    tooltip: Option<SmolStr>,
    disabled: bool,
    selected: bool,
    callback: Option<Rc<dyn Fn(&mut ActionCtx<'_>)>>,
    content: Option<Rc<Content>>,
    geometry: Rc<RefCell<Option<NodeId>>>,
}

impl ChromeButton {
    pub fn new(app: &mut App, theme: ThemeHandle, key: impl Into<SmolStr>) -> Self {
        Self {
            interactive: Interactive::new(app, theme, key),
            icon: None,
            accent: ChromeAccent::Brand,
            label: None,
            tooltip: None,
            disabled: false,
            selected: false,
            callback: None,
            content: None,
            geometry: Rc::new(RefCell::new(None)),
        }
    }

    #[must_use]
    pub fn icon(mut self, icon: IconKind) -> Self {
        self.icon = Some(icon);
        self
    }

    #[must_use]
    pub fn accent(mut self, accent: ChromeAccent) -> Self {
        self.accent = accent;
        self
    }

    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn tooltip_text(mut self, text: impl Into<SmolStr>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn on_click(mut self, callback: impl Fn(&mut ActionCtx<'_>) + 'static) -> Self {
        self.callback = Some(Rc::new(callback));
        self
    }

    #[must_use]
    pub fn content(
        mut self,
        content: impl Fn(&mut App, WindowId, NodeId) -> Result<(), EngineError> + 'static,
    ) -> Self {
        self.content = Some(Rc::new(content));
        self
    }

    #[must_use]
    pub fn node(&self) -> Option<NodeId> {
        *self.geometry.borrow()
    }

    pub fn build(
        &self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<NodeId, EngineError> {
        let mut interactive = self
            .interactive
            .clone()
            .with_box_size(Some(CHROME_SIZE), Some(CHROME_SIZE))
            .chrome(false)
            .variant(InteractiveVariant::Ghost)
            .role_palette(chrome_palette(self.accent))
            .disabled(self.disabled)
            .selected(self.selected);
        if let Some(label) = &self.label {
            interactive = interactive.label(label.clone());
        }
        if let Some(tooltip) = &self.tooltip {
            interactive = interactive.tooltip_text(tooltip.clone());
        }
        if let Some(callback) = &self.callback {
            let callback = Rc::clone(callback);
            interactive = interactive.on_click(move |ctx| callback(ctx));
        }
        let icon = self.icon;
        let content = self.content.clone();
        let for_icon = interactive.clone();
        let watcher = interactive.clone();
        let node = interactive.build(app, window, parent, move |app, window, parent| {
            if let Some(kind) = icon {
                let icon_node =
                    mount_dynamic_icon(app, window, parent, kind, CHROME_ICON_SIZE, move |cx| {
                        StylePatch {
                            foreground: Some(for_icon.foreground_color(cx)),
                            ..StylePatch::default()
                        }
                    })?;
                watcher.watch(icon_node);
            }
            if let Some(content) = content {
                content(app, window, parent)?;
            }
            Ok(())
        })?;
        *self.geometry.borrow_mut() = Some(node);
        Ok(node)
    }

    pub fn sync(&self, app: &mut App) -> Result<bool, EngineError> {
        self.interactive.sync(app)
    }

    pub fn set_disabled(&self, app: &mut App, disabled: bool) -> bool {
        self.interactive.set_disabled(app, disabled)
    }

    pub fn set_selected(&self, app: &mut App, selected: bool) -> bool {
        self.interactive.set_selected(app, selected)
    }

    pub fn release(&self, app: &mut App) -> usize {
        self.interactive.release(app)
    }
}

fn chrome_palette(accent: ChromeAccent) -> RolePalette {
    let (hover, active) = match accent {
        ChromeAccent::Brand => (
            StateColor::Role(Role::BrandBase),
            StateColor::Role(Role::BrandActive),
        ),
        ChromeAccent::Fixed(color) => (StateColor::Fixed(color), StateColor::Fixed(color)),
    };
    let state = |foreground| StateRoles {
        background: None,
        foreground,
        border: None,
    };
    RolePalette {
        normal: state(StateColor::Role(Role::FgDefault)),
        hover: state(hover),
        active: state(active),
        disabled: state(StateColor::Role(Role::FgDisabled)),
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use ui_core::{
        a11y::A11yRole,
        event::{InputEvent, KeyCode, Modifiers, PointerButton},
        math::{LogicalPoint, LogicalSize, px},
        node::{id::NodeId, tree::NodeKind},
        paint::color::{Color, ColorResolver},
        test_support::app::TestApp,
    };

    use super::{ChromeAccent, ChromeButton};
    use crate::{
        kit::icon::IconKind,
        theme::{appearance::Appearance, handle::ThemeHandle, resolved::Theme, role::Role},
    };

    struct Harness {
        app: TestApp,
        button: ChromeButton,
        node: NodeId,
        theme: ThemeHandle,
    }

    fn harness_with(
        accent: ChromeAccent,
        configure: impl FnOnce(ChromeButton) -> ChromeButton,
    ) -> Harness {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let button = configure(
            ChromeButton::new(app.app_mut(), theme.clone(), "chrome")
                .icon(IconKind::GearSix)
                .accent(accent)
                .a11y_label("Settings")
                .tooltip_text("Settings"),
        );
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = button.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        let _ = button.sync(app.app_mut());
        let _ = app.drain().expect("frame");
        Harness {
            app,
            button,
            node,
            theme,
        }
    }

    fn harness(accent: ChromeAccent) -> Harness {
        harness_with(accent, std::convert::identity)
    }

    fn settle(harness: &mut Harness) {
        for _ in 0..4 {
            harness.app.advance(Duration::from_millis(60));
            let _ = harness.app.drain().expect("frame");
            let _ = harness.button.sync(harness.app.app_mut());
        }
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("frame");
        let _ = harness.button.sync(harness.app.app_mut());
        let _ = harness.app.drain().expect("frame");
    }

    fn center(app: &TestApp, node: NodeId) -> LogicalPoint {
        let bounds = app.probe().bounds(node).expect("bounds");
        LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        )
    }

    fn hover(harness: &mut Harness) {
        let point = center(&harness.app, harness.node);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(point, Modifiers::empty()));
        let _ = harness.button.sync(harness.app.app_mut());
        settle(harness);
    }

    fn node_patch(harness: &Harness) -> ui_core::paint::style::StylePatch {
        let window = harness.app.window_id();
        harness
            .app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(harness.node)
            .expect("node")
            .style_patch()
            .clone()
    }

    fn icon_patch(harness: &Harness) -> ui_core::paint::style::StylePatch {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let icon = tree.children_ids(harness.node).next().expect("the icon");
        tree.get(icon).expect("the icon").style_patch().clone()
    }

    fn resolved(color: Color) -> [f32; 4] {
        ColorResolver.resolve(color).components
    }

    fn assert_color(actual: Option<Color>, expected: Color, message: &str) {
        let actual = resolved(actual.unwrap_or(Color::TRANSPARENT));
        let expected = resolved(expected);
        for (channel, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (actual - expected).abs() < 1.0e-5,
                "{message}: channel {channel} is {actual} where {expected} is expected"
            );
        }
    }

    #[test]
    fn a_chrome_button_is_a_twenty_four_pixel_square_with_a_sixteen_pixel_icon() {
        let harness = harness(ChromeAccent::Brand);
        let bounds = harness.app.probe().bounds(harness.node).expect("bounds");
        assert_eq!(bounds.size, LogicalSize::new(px(24.0), px(24.0)));
        assert_eq!(
            node_patch(&harness).cursor,
            Some(ui_core::paint::style::Cursor::Default),
            "the chrome control uses the arrow cursor"
        );
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let icon = tree.children_ids(harness.node).next().expect("the icon");
        assert!(matches!(
            tree.get(icon).expect("the icon").kind(),
            NodeKind::Image(_)
        ));
        assert_eq!(
            tree.get(icon).expect("the icon").layout().bounds.size,
            LogicalSize::new(px(16.0), px(16.0))
        );
    }

    #[test]
    fn the_brand_accent_tints_the_icon_without_painting_a_background() {
        let mut harness = harness(ChromeAccent::Brand);
        let theme = Theme::of(Appearance::Light);
        assert_color(
            icon_patch(&harness).foreground,
            theme.role(Role::FgDefault),
            "normal state uses the theme foreground",
        );
        assert_eq!(node_patch(&harness).background, None, "no background");

        hover(&mut harness);
        assert_color(
            icon_patch(&harness).foreground,
            theme.role(Role::BrandBase),
            "hover tints the icon with the brand color",
        );
        assert_eq!(
            node_patch(&harness).background,
            None,
            "hover paints no background"
        );

        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.button.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_color(
            icon_patch(&harness).foreground,
            theme.role(Role::BrandActive),
            "pressed tints the icon with the active brand color",
        );
        assert_eq!(
            node_patch(&harness).background,
            None,
            "pressed paints no background"
        );
    }

    #[test]
    fn a_fixed_accent_stays_fixed_across_appearances() {
        let fixed = Color::srgb(0.9, 0.05, 0.1, 1.0);
        let mut harness = harness(ChromeAccent::Fixed(fixed));
        hover(&mut harness);
        assert_color(
            icon_patch(&harness).foreground,
            fixed,
            "the fixed accent is used on hover",
        );

        assert!(
            harness
                .theme
                .set_appearance(harness.app.app_mut(), Appearance::Dark),
            "the theme switches"
        );
        let _ = harness.app.drain().expect("theme frame");
        let _ = harness.button.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_color(
            icon_patch(&harness).foreground,
            fixed,
            "the fixed accent does not follow the appearance",
        );
    }

    #[test]
    fn the_chrome_button_keeps_click_focus_and_a11y() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let button = ChromeButton::new(app.app_mut(), theme, "chrome-click")
            .icon(IconKind::X)
            .accent(ChromeAccent::Fixed(Color::srgb(0.9, 0.05, 0.1, 1.0)))
            .a11y_label("Close")
            .on_click(move |_| counter.set(counter.get() + 1));
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = button.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        let point = center(&app, node);
        let _ = app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(calls.get(), 1, "a click runs the callback");

        let _ = app.app_mut().set_focus(window, Some(node));
        let _ = button.sync(app.app_mut());
        let _ = app.drain().expect("focus frame");
        let snapshot = app.a11y().expect("a11y");
        let record = snapshot.node_for(node).expect("a11y node");
        assert_eq!(record.role, A11yRole::Button);
        assert_eq!(record.label_text(), Some("Close"));
    }

    #[test]
    fn disabling_a_chrome_button_greys_the_icon_and_blocks_the_callback() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        let mut harness = harness_with(ChromeAccent::Brand, move |button| {
            button.disabled(true).on_click(move |_| {
                counter.set(counter.get() + 1);
            })
        });
        let theme = Theme::of(Appearance::Light);
        assert_color(
            icon_patch(&harness).foreground,
            theme.role(Role::FgDisabled),
            "disabled uses the disabled foreground",
        );
        assert_eq!(node_patch(&harness).enabled, Some(false));
        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(calls.get(), 0, "a disabled chrome button does not click");
    }

    #[test]
    fn the_content_hook_mounts_custom_content_inside_the_square() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let button = ChromeButton::new(app.app_mut(), theme, "chrome-content")
            .a11y_label("Account")
            .content(|app, window, parent| {
                let tree = app
                    .window_mut(window)
                    .ok_or(ui_core::error::EngineError::UnknownWindow { window })?
                    .tree_mut();
                ui_core::node::builder::NodeBuilder::boxed()
                    .id("TEST_CHROME_CONTENT")
                    .style(
                        ui_core::paint::style_builder::StyleBuilder::new()
                            .size(px(16.0), px(16.0))
                            .build(),
                    )
                    .build(tree, parent)?;
                Ok(())
            });
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = button.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        let tree = app.app().window(window).expect("window").tree();
        let content = tree.children_ids(node).next().expect("the content");
        assert_eq!(tree.debug_id(content), Some("TEST_CHROME_CONTENT"));
        assert_eq!(
            tree.get(content).expect("content").layout().bounds.size,
            LogicalSize::new(px(16.0), px(16.0))
        );
    }

    #[test]
    fn the_chrome_palette_has_no_background_or_border_in_any_state() {
        let palette = super::chrome_palette(ChromeAccent::Brand);
        for state in [
            palette.normal,
            palette.hover,
            palette.active,
            palette.disabled,
        ] {
            assert!(state.background.is_none());
            assert!(state.border.is_none());
        }
    }

    #[test]
    fn keyboard_activation_reaches_the_callback() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        let mut harness = harness_with(ChromeAccent::Brand, move |button| {
            button.on_click(move |_| {
                counter.set(counter.get() + 1);
            })
        });
        let window = harness.app.window_id();
        assert!(harness.app.app_mut().set_focus(window, Some(harness.node)));
        for code in [KeyCode::Enter, KeyCode::Space] {
            let _ = harness
                .app
                .inject(InputEvent::key_down(code, Modifiers::empty()));
            let _ = harness
                .app
                .inject(InputEvent::key_up(code, Modifiers::empty()));
        }
        assert_eq!(calls.get(), 2);
    }
}
