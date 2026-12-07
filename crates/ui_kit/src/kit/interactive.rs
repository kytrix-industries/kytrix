use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    event::Action,
    focus::behavior::FocusBehavior,
    interaction::{ActionCtx, AnimatedValue, AnimationSpec, Easing},
    math::LogicalPx,
    node::{
        builder::NodeBuilder,
        dependency::ReadCtx,
        id::NodeId,
        signal::{Signal, SignalScope, Transient},
    },
    paint::{
        color::{Color, ColorResolver},
        primitive::Border,
        style::{Cursor, StylePatch},
        style_builder::{PaintBuilder, StyleBuilder},
    },
    popup::HasPopup,
    window::WindowId,
};

use crate::{
    kit::size::{UnifiedSizable, UnifiedSize},
    theme::{
        components::{
            ComponentColors, InteractiveElementColors, InteractiveState, InteractiveStateColors,
            InteractiveVariant,
        },
        focus::focus_ring,
        handle::ThemeHandle,
        role::Role,
    },
};

const CORNER_RADIUS: LogicalPx = LogicalPx::new(4.0);

const CLICK_ACTION_SUFFIX: &str = ".click";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StateColor {
    Role(Role),
    Fixed(Color),
}

impl From<Role> for StateColor {
    fn from(role: Role) -> Self {
        Self::Role(role)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StateRoles {
    pub background: Option<Role>,
    pub foreground: StateColor,
    pub border: Option<Role>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RolePalette {
    pub normal: StateRoles,
    pub hover: StateRoles,
    pub active: StateRoles,
    pub disabled: StateRoles,
}

#[derive(Clone)]
pub struct Interactive {
    inner: Rc<InteractiveInner>,
    variant: InteractiveVariant,
    palette: Option<RolePalette>,
    size: UnifiedSize,
    width: Option<LogicalPx>,
    height: Option<LogicalPx>,
    disabled: bool,
    loading: bool,
    selected: bool,
    force_hover: bool,
    label: Option<SmolStr>,
    a11y_label_signal: Option<Signal<SmolStr>>,
    a11y_expanded: Option<Signal<bool>>,
    a11y_has_popup: Option<HasPopup>,
    a11y_role: A11yRole,
    checked: Option<Signal<bool>>,
    a11y_set: Option<(usize, usize)>,
    tooltip: Option<SmolStr>,
    action: Option<Action>,
    callback: Option<Rc<dyn Fn(&mut ActionCtx<'_>)>>,
    corner_radii: [LogicalPx; 4],
    focus: FocusBehavior,
    chrome: bool,
}

struct InteractiveInner {
    key: SmolStr,
    theme: ThemeHandle,
    scope: SignalScope,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    disabled: Signal<bool>,
    loading: Signal<bool>,
    selected: Signal<bool>,
    force_hover: Signal<bool>,
    state: Signal<InteractiveState>,
    previous: Signal<InteractiveState>,
    mix: Transient<f32>,
    geometry: RefCell<Geometry>,
    built_action: RefCell<Option<Action>>,
    watched: RefCell<Vec<NodeId>>,
}

#[derive(Default)]
struct Geometry {
    window: Option<WindowId>,
    node: Option<NodeId>,
}

impl Interactive {
    pub fn new(app: &mut App, theme: ThemeHandle, key: impl Into<SmolStr>) -> Self {
        let scope = app.signal_scope();
        Self {
            inner: Rc::new(InteractiveInner {
                key: key.into(),
                theme,
                scope,
                hovered: Cell::new(false),
                pressed: Cell::new(false),
                disabled: app.signal_scoped(scope, false),
                loading: app.signal_scoped(scope, false),
                selected: app.signal_scoped(scope, false),
                force_hover: app.signal_scoped(scope, false),
                state: app.signal_scoped(scope, InteractiveState::Normal),
                previous: app.signal_scoped(scope, InteractiveState::Normal),
                mix: app.transient_scoped(scope, 1.0),
                geometry: RefCell::new(Geometry::default()),
                built_action: RefCell::new(None),
                watched: RefCell::new(Vec::new()),
            }),
            variant: InteractiveVariant::default(),
            palette: None,
            size: UnifiedSize::Medium,
            width: None,
            height: None,
            disabled: false,
            loading: false,
            selected: false,
            force_hover: false,
            label: None,
            a11y_label_signal: None,
            a11y_expanded: None,
            a11y_has_popup: None,
            a11y_role: A11yRole::Button,
            checked: None,
            a11y_set: None,
            tooltip: None,
            action: None,
            callback: None,
            corner_radii: [CORNER_RADIUS; 4],
            focus: FocusBehavior::Tab,
            chrome: true,
        }
    }

    #[must_use]
    pub fn variant(mut self, variant: InteractiveVariant) -> Self {
        self.variant = variant;
        self
    }

    #[must_use]
    pub fn role_palette(mut self, palette: RolePalette) -> Self {
        self.palette = Some(palette);
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn force_hover(mut self, force_hover: bool) -> Self {
        self.force_hover = force_hover;
        self
    }

    #[must_use]
    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn a11y_role(mut self, role: A11yRole) -> Self {
        self.a11y_role = role;
        self
    }

    #[must_use]
    pub fn checked_signal(mut self, checked: Signal<bool>) -> Self {
        self.checked = Some(checked);
        self
    }

    #[must_use]
    pub fn a11y_set(mut self, index: usize, count: usize) -> Self {
        self.a11y_set = Some((index, count));
        self
    }

    #[must_use]
    pub fn a11y_label_signal(mut self, label: Signal<SmolStr>) -> Self {
        self.a11y_label_signal = Some(label);
        self
    }

    #[must_use]
    pub fn a11y_expanded(mut self, expanded: Signal<bool>) -> Self {
        self.a11y_expanded = Some(expanded);
        self
    }

    #[must_use]
    pub fn a11y_has_popup(mut self, has_popup: HasPopup) -> Self {
        self.a11y_has_popup = Some(has_popup);
        self
    }

    #[must_use]
    pub fn chrome(mut self, chrome: bool) -> Self {
        self.chrome = chrome;
        self
    }

    #[must_use]
    pub fn tooltip_text(mut self, text: impl Into<SmolStr>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    #[must_use]
    pub fn action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    #[must_use]
    pub fn on_click(mut self, callback: impl Fn(&mut ActionCtx<'_>) + 'static) -> Self {
        self.callback = Some(Rc::new(callback));
        self
    }

    #[must_use]
    pub fn corner_radius(mut self, radius: LogicalPx) -> Self {
        self.corner_radii = [radius; 4];
        self
    }

    #[must_use]
    pub fn corner_radii(mut self, radii: [LogicalPx; 4]) -> Self {
        self.corner_radii = radii;
        self
    }

    #[must_use]
    pub fn focus(mut self, focus: FocusBehavior) -> Self {
        self.focus = focus;
        self
    }

    #[must_use]
    pub(crate) fn with_box_size(
        mut self,
        width: Option<LogicalPx>,
        height: Option<LogicalPx>,
    ) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    #[must_use]
    pub fn unified_size(&self) -> UnifiedSize {
        self.size
    }

    #[must_use]
    pub fn action_identity(&self) -> Option<Action> {
        self.click_action()
    }

    fn click_action(&self) -> Option<Action> {
        self.action.clone().or_else(|| {
            self.callback
                .as_ref()
                .map(|_| Action::Custom(format_smolstr!("{}{CLICK_ACTION_SUFFIX}", self.inner.key)))
        })
    }

    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.inner.key
    }

    #[must_use]
    pub fn node(&self) -> Option<NodeId> {
        self.inner.geometry.borrow().node
    }

    #[must_use]
    pub fn window(&self) -> Option<WindowId> {
        self.inner.geometry.borrow().window
    }

    #[must_use]
    pub fn state(&self, app: &App) -> InteractiveState {
        app.read_with(&self.inner.state, |state| *state)
    }

    #[must_use]
    pub fn mix(&self, app: &App) -> f32 {
        *app.read_transient(&self.inner.mix)
    }

    #[must_use]
    pub fn disabled_signal(&self) -> Signal<bool> {
        self.inner.disabled
    }

    pub fn set_disabled(&self, app: &mut App, disabled: bool) -> bool {
        app.write(&self.inner.disabled, disabled)
    }

    pub fn set_loading(&self, app: &mut App, loading: bool) -> bool {
        app.write(&self.inner.loading, loading)
    }

    pub fn set_selected(&self, app: &mut App, selected: bool) -> bool {
        app.write(&self.inner.selected, selected)
    }

    pub fn set_force_hover(&self, app: &mut App, force_hover: bool) -> bool {
        app.write(&self.inner.force_hover, force_hover)
    }

    pub fn build(
        &self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
        content: impl FnOnce(&mut App, WindowId, NodeId) -> Result<(), EngineError>,
    ) -> Result<NodeId, EngineError> {
        if app.window(window).is_none() {
            return Err(EngineError::UnknownWindow { window });
        }
        let inner = &self.inner;
        app.write(&inner.disabled, self.disabled);
        app.write(&inner.loading, self.loading);
        app.write(&inner.selected, self.selected);
        app.write(&inner.force_hover, self.force_hover);
        let initial = initial_state(self.disabled, self.loading, self.selected);
        app.write(&inner.state, initial);
        app.write(&inner.previous, initial);
        app.write_transient(&inner.mix, 1.0);

        let action = self.click_action();
        *inner.built_action.borrow_mut() = action.clone();

        let theme = inner.theme.clone();
        let variant = self.variant;
        let palette = self.palette;
        let state = inner.state;
        let previous = inner.previous;
        let mix = inner.mix;
        let disabled = inner.disabled;
        let loading = inner.loading;
        let selected = inner.selected;
        let a11y_label = self.label.clone();
        let a11y_label_signal = self.a11y_label_signal;
        let a11y_expanded = self.a11y_expanded;
        let a11y_has_popup = self.a11y_has_popup;
        let a11y_role = self.a11y_role;
        let checked = self.checked;
        let a11y_set = self.a11y_set;
        let chrome = self.chrome;

        let style = {
            let mut style = StyleBuilder::new()
                .flex_row()
                .items_center()
                .gap(self.size.gap())
                .height(self.height.unwrap_or_else(|| self.size.h()));
            style = if let Some(width) = self.width {
                style.width(width).justify_center()
            } else {
                style.padding_x(self.size.px())
            };
            if chrome {
                style = style.border(theme.tokens().border_width);
            }
            style.build()
        };
        let paint = {
            let mut paint = PaintBuilder::new().build();
            paint.corner_radius = self.corner_radii;
            paint
        };
        let base_border = theme.tokens().border_width;
        let observed = Rc::clone(&self.inner);

        let mut builder = NodeBuilder::boxed()
            .id(format_smolstr!("{}:interactive", inner.key))
            .style(style)
            .paint(paint)
            .focus(self.focus)
            .bind_style(move |cx| {
                let hovered = cx.hover().within;
                if observed.hovered.replace(hovered) != hovered {
                    cx.request_frame();
                }
                let pressed = cx.pressed().within;
                if observed.pressed.replace(pressed) != pressed {
                    cx.request_frame();
                }
                let (current, last, progress) = {
                    let current = *cx.read(&state);
                    let last = *cx.read(&previous);
                    let progress = *cx.read_transient(&mix);
                    (current, last, progress)
                };
                let colors = lerped_colors(cx, &theme, variant, palette, last, current, progress);
                let enabled = !*cx.read(&disabled) && !*cx.read(&loading);
                StylePatch {
                    background: chrome.then_some(colors.background),
                    foreground: Some(colors.foreground),
                    border: chrome.then_some(Border {
                        width: base_border,
                        color: colors.border,
                    }),
                    enabled: (!enabled).then_some(false),
                    pointer_events: (!enabled).then_some(false),
                    cursor: Some(if enabled {
                        Cursor::Default
                    } else {
                        Cursor::NotAllowed
                    }),
                    focus_ring: Some(focus_ring(cx, &theme)),
                    ..StylePatch::default()
                }
            })
            .bind_a11y(move |cx| A11yPatch {
                label: match a11y_label_signal {
                    Some(signal) => Some(cx.read(&signal).clone()),
                    None => a11y_label.clone(),
                },
                expanded: a11y_expanded.map(|signal| *cx.read(&signal)),
                has_popup: a11y_has_popup,
                busy: Some(*cx.read(&loading)),
                selected: Some(*cx.read(&selected)),
                checked: checked.map(|signal| *cx.read(&signal)),
                pos_in_set: a11y_set.map(|(index, _)| index),
                size_of_set: a11y_set.map(|(_, count)| count),
                ..A11yPatch::default()
            })
            .a11y(A11yOverride {
                role: Some(a11y_role),
                label: self.label.clone(),
                ..A11yOverride::default()
            });
        if let Some(action) = action {
            builder = builder.on_click(action.clone());
            if let Some(callback) = self.callback.clone() {
                let disabled = inner.disabled;
                let loading = inner.loading;
                builder = builder.on_action_handler(action, move |ctx| {
                    let off = *ctx.read(&disabled) || *ctx.read(&loading);
                    if off {
                        return;
                    }
                    callback(ctx);
                });
            }
        }
        let node = {
            let tree = app
                .window_mut(window)
                .ok_or(EngineError::UnknownWindow { window })?
                .tree_mut();
            builder.build(tree, parent)?
        };
        {
            let mut geometry = inner.geometry.borrow_mut();
            geometry.window = Some(window);
            geometry.node = Some(node);
        }
        content(app, window, node)?;
        Ok(node)
    }

    pub fn build_bare(
        &self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<NodeId, EngineError> {
        self.build(app, window, parent, |_, _, _| Ok(()))
    }

    pub fn foreground_color(&self, cx: &mut ReadCtx<'_>) -> Color {
        let (current, last, progress) = {
            let current = *cx.read(&self.inner.state);
            let last = *cx.read(&self.inner.previous);
            let progress = *cx.read_transient(&self.inner.mix);
            (current, last, progress)
        };
        lerped_colors(
            cx,
            &self.inner.theme,
            self.variant,
            self.palette,
            last,
            current,
            progress,
        )
        .foreground
    }

    pub fn sync(&self, app: &mut App) -> Result<bool, EngineError> {
        let Some(window) = self.inner.geometry.borrow().window else {
            return Ok(false);
        };
        let mut changed = false;
        let disabled = app.read_with(&self.inner.disabled, |value| *value);
        let loading = app.read_with(&self.inner.loading, |value| *value);
        let pressed = self.inner.pressed.get();
        let selected = app.read_with(&self.inner.selected, |value| *value);
        let force_hover = app.read_with(&self.inner.force_hover, |value| *value);
        let next = if disabled || loading {
            InteractiveState::Disabled
        } else if pressed || selected {
            InteractiveState::Active
        } else if self.inner.hovered.get() || force_hover {
            InteractiveState::Hover
        } else {
            InteractiveState::Normal
        };
        let last = app.read_with(&self.inner.state, |state| *state);
        if next != last {
            app.write(&self.inner.previous, last);
            app.write(&self.inner.state, next);
            app.write_transient(&self.inner.mix, 0.0);
            let nodes = self.animation_nodes();
            app.animate_values(
                window,
                AnimatedValue::Scalar {
                    target: self.inner.mix,
                    to: 1.0,
                },
                &nodes,
                AnimationSpec::Tween {
                    duration: self.inner.theme.tokens().animation_tick,
                    easing: Easing::EaseOutCubic,
                },
            )?;
            changed = true;
        }
        Ok(changed)
    }

    pub fn watch(&self, node: NodeId) {
        let mut watched = self.inner.watched.borrow_mut();
        if !watched.contains(&node) {
            watched.push(node);
        }
    }

    #[must_use]
    pub fn animation_nodes(&self) -> Vec<NodeId> {
        let mut nodes = Vec::with_capacity(1 + self.inner.watched.borrow().len());
        if let Some(node) = self.inner.geometry.borrow().node {
            nodes.push(node);
        }
        nodes.extend(self.inner.watched.borrow().iter().copied());
        nodes
    }

    pub fn release(&self, app: &mut App) -> usize {
        let geometry = std::mem::take(&mut *self.inner.geometry.borrow_mut());
        let action = self
            .inner
            .built_action
            .borrow_mut()
            .take()
            .or_else(|| self.click_action());
        if let (Some(window), Some(node), Some(action)) = (geometry.window, geometry.node, action) {
            let _ = app.clear_action_handler(window, node, &action);
        }
        app.release_scope(self.inner.scope)
    }
}

impl UnifiedSizable for Interactive {
    fn with_unified_size(mut self, size: UnifiedSize) -> Self {
        self.size = size;
        self
    }
}

fn initial_state(disabled: bool, loading: bool, selected: bool) -> InteractiveState {
    if disabled || loading {
        InteractiveState::Disabled
    } else if selected {
        InteractiveState::Active
    } else {
        InteractiveState::Normal
    }
}

fn variant_colors(
    components: &ComponentColors,
    variant: InteractiveVariant,
) -> &InteractiveStateColors {
    match variant {
        InteractiveVariant::Filled => &components.interactive.filled,
        InteractiveVariant::Tonal => &components.interactive.tonal,
        InteractiveVariant::Outline => &components.interactive.outline,
        InteractiveVariant::Ghost => &components.interactive.ghost,
    }
}

fn lerped_colors(
    cx: &mut ReadCtx<'_>,
    theme: &ThemeHandle,
    variant: InteractiveVariant,
    palette: Option<RolePalette>,
    from: InteractiveState,
    to: InteractiveState,
    mix: f32,
) -> InteractiveElementColors {
    let from = state_colors(cx, theme, variant, palette, from);
    let to = state_colors(cx, theme, variant, palette, to);
    let resolver = ColorResolver;
    InteractiveElementColors {
        background: resolver.lerp_color(from.background, to.background, mix),
        foreground: resolver.lerp_color(from.foreground, to.foreground, mix),
        border: resolver.lerp_color(from.border, to.border, mix),
    }
}

fn state_colors(
    cx: &mut ReadCtx<'_>,
    theme: &ThemeHandle,
    variant: InteractiveVariant,
    palette: Option<RolePalette>,
    state: InteractiveState,
) -> InteractiveElementColors {
    if let Some(palette) = palette {
        let roles = match state {
            InteractiveState::Normal => palette.normal,
            InteractiveState::Hover => palette.hover,
            InteractiveState::Active => palette.active,
            InteractiveState::Disabled => palette.disabled,
        };
        return InteractiveElementColors {
            background: roles
                .background
                .map_or(Color::TRANSPARENT, |role| theme.role(cx, role)),
            foreground: match roles.foreground {
                StateColor::Role(role) => theme.role(cx, role),
                StateColor::Fixed(color) => color,
            },
            border: roles
                .border
                .map_or(Color::TRANSPARENT, |role| theme.role(cx, role)),
        };
    }
    *state_entry(variant_colors(theme.components(cx), variant), state)
}

fn state_entry(
    colors: &InteractiveStateColors,
    state: InteractiveState,
) -> &InteractiveElementColors {
    match state {
        InteractiveState::Normal => &colors.normal,
        InteractiveState::Hover => &colors.hover,
        InteractiveState::Active => &colors.active,
        InteractiveState::Disabled => &colors.disabled,
    }
}

pub(crate) fn mount_dynamic_icon(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    kind: crate::kit::icon::IconKind,
    size: LogicalPx,
    bind_style: impl Fn(&mut ReadCtx<'_>) -> StylePatch + 'static,
) -> Result<NodeId, EngineError> {
    debug_assert!(
        size.is_finite() && size > LogicalPx::ZERO,
        "icon size must be a positive logical length"
    );
    let resource = app.insert_svg_for_window(
        window,
        crate::kit::icon::svg(kind).as_bytes(),
        crate::kit::icon::ICON_INTRINSIC_SIZE,
    )?;
    let mut style = ui_core::paint::style::Style::default();
    style.size_length(size, size);
    NodeBuilder::image(resource.id(), ui_core::node::image::ImageFit::Fill)
        .style(style)
        .bind_style(bind_style)
        .a11y(A11yOverride {
            hidden: true,
            ..A11yOverride::default()
        })
        .build(
            app.window_mut(window)
                .ok_or(EngineError::UnknownWindow { window })?
                .tree_mut(),
            parent,
        )
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use taffy::style::Dimension;
    use ui_core::{
        a11y::A11yRole,
        event::{ActionSource, InputEvent, KeyCode, Modifiers, PointerButton},
        math::{LogicalPoint, px},
        node::{dirty::DirtyFlags, id::NodeId},
        paint::{
            color::{Color, ColorResolver},
            style::Cursor,
        },
        test_support::{
            app::TestApp,
            record::{FrameRecord, QuadRecord},
        },
    };

    use super::{Interactive, InteractiveState, InteractiveVariant};
    use crate::{
        kit::size::{UnifiedSizable, UnifiedSize},
        theme::{appearance::Appearance, handle::ThemeHandle, resolved::Theme},
    };

    struct Harness {
        app: TestApp,
        interactive: Interactive,
        node: NodeId,
    }

    fn harness_with(configure: impl FnOnce(Interactive) -> Interactive) -> Harness {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let interactive = configure(Interactive::new(app.app_mut(), theme, "test"));
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = interactive
            .build_bare(app.app_mut(), window, root)
            .expect("build");
        let _ = app.drain().expect("首帧");
        Harness {
            app,
            interactive,
            node,
        }
    }

    fn harness() -> Harness {
        harness_with(std::convert::identity)
    }

    fn settle(harness: &mut Harness) {
        for _ in 0..4 {
            harness.app.advance(Duration::from_millis(60));
            let _ = harness.app.drain().expect("frame");
            let _ = harness.interactive.sync(harness.app.app_mut());
        }
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("frame");
        let _ = harness.interactive.sync(harness.app.app_mut());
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
        let _ = harness.interactive.sync(harness.app.app_mut());
        settle(harness);
    }

    fn patch(harness: &Harness) -> ui_core::paint::style::StylePatch {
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

    fn light_theme() -> Theme {
        Theme::of(Appearance::Light)
    }

    fn resolved(color: Color) -> [f32; 4] {
        ColorResolver.resolve(color).components
    }

    fn assert_color(actual: Option<Color>, expected: Color, message: &str) {
        assert_eq!(actual.map(resolved), Some(resolved(expected)), "{message}");
    }

    fn ring_quads(record: &FrameRecord, node: NodeId) -> Vec<QuadRecord> {
        let Some(frame) = record.frame.as_ref() else {
            return Vec::new();
        };
        frame
            .quads
            .iter()
            .filter(|quad| quad.node == node && quad.fill.is_transparent() && quad.border.is_some())
            .copied()
            .collect()
    }

    #[test]
    fn hovering_switches_the_state_and_the_patch_to_the_hover_recipe() {
        let mut harness = harness();
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal
        );
        hover(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover,
            "指针悬停后状态必须是 Hover"
        );
        let recipe = light_theme().components().interactive.filled.hover;
        assert_color(patch(&harness).background, recipe.background, "背景配方");
        assert_color(patch(&harness).foreground, recipe.foreground, "前景配方");

        let point = LogicalPoint::new(px(400.0), px(300.0));
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(point, Modifiers::empty()));
        let _ = harness.interactive.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal,
            "指针离开后回到 Normal"
        );
    }

    #[test]
    fn pressing_and_releasing_the_primary_button_moves_through_active() {
        let mut harness = harness();
        hover(&mut harness);
        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.app.drain().expect("按下帧");
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Active,
            "按下必须让引擎的 press 链进入 Active"
        );
        settle(&mut harness);
        let recipe = light_theme().components().interactive.filled.active;
        assert_color(patch(&harness).background, recipe.background, "背景配方");

        let _ = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.app.drain().expect("抬起帧");
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover,
            "抬起后回到悬停（指针仍在控件上）"
        );
    }

    #[test]
    fn a_press_that_is_the_last_message_reaches_active_without_new_input() {
        let mut harness = harness();
        hover(&mut harness);
        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let requests = harness.app.app().frame_requests();
        let _ = harness.app.drain().expect("观测帧");
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover,
            "观测帧的帧钩子早于样式求值，只能看到旧的观测"
        );
        assert!(
            harness.app.app().frame_requests() > requests,
            "观测帧必须安排后续帧，否则按住不放永远等不到状态迁移"
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Active,
            "无新输入的下一次泵迭代必须消费观测并进入 Active"
        );
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("动画帧");
        let recipe = light_theme().components().interactive.filled.active;
        assert_color(patch(&harness).background, recipe.background, "背景配方");
        assert_color(patch(&harness).foreground, recipe.foreground, "前景配方");
    }

    #[test]
    fn a_hover_that_is_the_last_message_reaches_hover_without_new_input() {
        let mut harness = harness();
        let point = center(&harness.app, harness.node);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(point, Modifiers::empty()));
        let requests = harness.app.app().frame_requests();
        let _ = harness.app.drain().expect("观测帧");
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal,
            "观测帧的帧钩子早于样式求值，只能看到旧的观测"
        );
        assert!(
            harness.app.app().frame_requests() > requests,
            "悬停作为最后一条消息时同样必须安排后续帧"
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover,
            "无新输入的下一次泵迭代必须消费观测并进入 Hover"
        );
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("动画帧");
        let recipe = light_theme().components().interactive.filled.hover;
        assert_color(patch(&harness).background, recipe.background, "背景配方");

        let away = LogicalPoint::new(px(400.0), px(300.0));
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(away, Modifiers::empty()));
        let _ = harness.app.drain().expect("离开观测帧");
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal,
            "指针离开作为最后一条消息时同样必须在下一次迭代回到 Normal"
        );
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("动画帧");
        let recipe = light_theme().components().interactive.filled.normal;
        assert_color(patch(&harness).background, recipe.background, "背景配方");
    }

    #[test]
    fn an_enabled_control_uses_the_arrow_cursor() {
        let harness = harness();
        assert_eq!(
            patch(&harness).cursor,
            Some(Cursor::Default),
            "启用态的默认 cursor 是箭头，不是手型"
        );
    }

    #[test]
    fn a_disabled_control_paints_the_disabled_recipe_and_ignores_the_pointer() {
        let mut harness = harness_with(|interactive| interactive.disabled(true));
        hover(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Disabled
        );
        let recipe = light_theme().components().interactive.filled.disabled;
        assert_color(patch(&harness).background, recipe.background, "背景配方");
        assert_eq!(patch(&harness).enabled, Some(false));
        assert_eq!(patch(&harness).pointer_events, Some(false));
        assert_eq!(patch(&harness).cursor, Some(Cursor::NotAllowed));

        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.app.drain().expect("按下帧");
        let _ = harness.interactive.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Disabled,
            "禁用控件不得进入按下态"
        );
        assert_color(
            patch(&harness).background,
            recipe.background,
            "禁用配方不变",
        );
    }

    #[test]
    fn loading_paints_disabled_but_reports_busy_to_a11y() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let interactive = Interactive::new(app.app_mut(), theme, "loading").loading(true);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = interactive
            .build_bare(app.app_mut(), window, root)
            .expect("build");
        let _ = app.drain().expect("frame");
        let snapshot = app.a11y().expect("a11y");
        let record = snapshot.node_for(node).expect("节点进 a11y");
        assert_eq!(record.role, A11yRole::Button);
        assert!(record.busy, "加载态必须宣告 busy");
    }

    #[test]
    fn a_focused_control_paints_the_engine_ring_and_keeps_its_border() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let theme = light_theme();
        let tokens = theme.tokens().focus_ring;
        let unfocused = patch(&harness);
        assert_eq!(unfocused.border.expect("普通边框").width, px(1.0));
        assert!(
            unfocused.focus_ring.is_some(),
            "环常驻 StylePatch，由引擎按 ring host 与 visible 决定画不画"
        );
        let initial = harness.app.frame_record().clone();
        assert!(initial.rendered, "构建帧必须提交像素");
        assert!(
            ring_quads(&initial, harness.node).is_empty(),
            "无焦点不得画环"
        );

        assert!(harness.app.app_mut().set_focus(window, Some(harness.node)));
        let _ = harness.interactive.sync(harness.app.app_mut());
        let focused_frame = harness.app.drain().expect("焦点帧").clone();
        assert!(
            focused_frame.rendered,
            "焦点变化自身必须驱动重绘（环宿主必须被标 PAINT）"
        );
        settle(&mut harness);
        assert_eq!(
            harness.app.app().focus(window).node,
            Some(harness.node),
            "前置：焦点落在控件上"
        );
        let focused = patch(&harness);
        let border = focused.border.expect("普通边框");
        assert_eq!(border.width, px(1.0), "聚焦不得加宽边框");
        assert_color(
            Some(border.color),
            theme.components().interactive.filled.normal.border,
            "边框色仍是语义配方色，不承载焦点",
        );
        let ring = focused.focus_ring.expect("环来自 StylePatch");
        assert_eq!(ring.width, tokens.width, "环宽来自主题 token");
        assert_eq!(ring.offset, tokens.offset, "环外扩来自主题 token");
        assert_color(
            Some(ring.color),
            theme.role(tokens.color),
            "环色来自主题角色",
        );
        let drawn = ring_quads(&focused_frame, harness.node);
        assert_eq!(drawn.len(), 1, "聚焦且可见时只画一个环：{drawn:?}");
        let bounds = harness.app.probe().bounds(harness.node).expect("bounds");
        assert_eq!(
            drawn[0].bounds,
            bounds.outset(tokens.offset),
            "环按 token 的 offset 外扩节点边界"
        );
        assert_eq!(
            drawn[0].border.map(|(width, _)| width),
            Some(tokens.width),
            "环图元边框宽度来自主题 token"
        );
        assert!(drawn[0].fill.is_transparent(), "环只有边框，不填充");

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
        let _ = harness.interactive.sync(harness.app.app_mut());
        let pointer_frame = harness.app.drain().expect("指针帧").clone();
        assert!(
            pointer_frame.rendered,
            "指针夺焦必须驱动重绘（旧环必须被擦除）"
        );
        settle(&mut harness);
        assert_eq!(
            harness.app.app().focus(window).node,
            Some(harness.node),
            "点击控件自身仍持有焦点"
        );
        assert!(
            ring_quads(&pointer_frame, harness.node).is_empty(),
            "指针夺焦后 focus.visible == false ⇒ 不画环"
        );
        assert_eq!(
            patch(&harness).border.expect("普通边框").width,
            px(1.0),
            "环消失不改边框"
        );
    }

    #[test]
    fn switching_the_appearance_repaints_the_ring_in_the_new_theme_color() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let light = light_theme();
        let tokens = light.tokens().focus_ring;
        let light_color = light.role(tokens.color);
        assert!(harness.app.app_mut().set_focus(window, Some(harness.node)));
        let _ = harness.interactive.sync(harness.app.app_mut());
        let focused = harness.app.drain().expect("焦点帧").clone();
        assert!(focused.rendered, "焦点变化自身必须驱动重绘");
        assert_color(
            patch(&harness).focus_ring.map(|ring| ring.color),
            light_color,
            "浅色外观下的环色来自主题角色",
        );
        let light_rings = ring_quads(&focused, harness.node);
        assert_eq!(light_rings.len(), 1, "浅色外观只画一个环：{light_rings:?}");
        assert_eq!(
            light_rings[0].border.map(|(_, color)| color.components),
            Some(resolved(light_color)),
            "帧内环色 = 浅色 LineFocus"
        );

        let theme = harness.interactive.inner.theme.clone();
        assert!(theme.set_appearance(harness.app.app_mut(), Appearance::Dark));
        let switched = harness.app.drain().expect("切主题帧").clone();
        assert!(switched.rendered, "切主题必须重绘环");
        let dark = Theme::of(Appearance::Dark);
        let dark_color = dark.role(tokens.color);
        assert_ne!(
            resolved(dark_color),
            resolved(light_color),
            "两种外观的 LineFocus 必须不同，否则测不出跟随"
        );
        assert_color(
            patch(&harness).focus_ring.map(|ring| ring.color),
            dark_color,
            "环 patch 颜色随主题重算",
        );
        let dark_rings = ring_quads(&switched, harness.node);
        assert_eq!(dark_rings.len(), 1, "深色外观仍只画一个环：{dark_rings:?}");
        assert_eq!(
            dark_rings[0].border.map(|(_, color)| color.components),
            Some(resolved(dark_color)),
            "帧内环色 = 深色 LineFocus"
        );
    }

    #[test]
    fn enter_and_space_on_the_focused_control_invoke_the_callback() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = calls.clone();
        let mut harness = harness_with(move |interactive| {
            interactive.on_click(move |_| counter.set(counter.get() + 1))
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
        assert_eq!(calls.get(), 2, "Enter / Space 各激活一次");
    }

    #[test]
    fn a_click_invokes_the_callback_and_a_press_does_not() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = calls.clone();
        let mut harness = harness_with(move |interactive| {
            interactive.on_click(move |_| counter.set(counter.get() + 1))
        });
        let point = center(&harness.app, harness.node);
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(calls.get(), 0, "只有抬起才派发 click");
        let _ = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn programmatic_dispatch_cannot_click_a_disabled_control() {
        let calls = Rc::new(Cell::new(0usize));
        let counter = calls.clone();
        let mut harness = harness_with(move |interactive| {
            interactive
                .disabled(true)
                .on_click(move |_| counter.set(counter.get() + 1))
        });
        let window = harness.app.window_id();
        let action = harness
            .interactive
            .action_identity()
            .expect("自动生成的动作身份");
        let node = harness.node;
        let _ =
            harness
                .app
                .app_mut()
                .dispatch_action(window, node, action, ActionSource::Programmatic);
        assert_eq!(calls.get(), 0, "禁用按钮的程序化 click 不得触发 on_click");
    }

    #[test]
    fn every_variant_and_state_matches_the_theme_recipe() {
        let cases = [
            (InteractiveVariant::Filled, "filled"),
            (InteractiveVariant::Tonal, "tonal"),
            (InteractiveVariant::Outline, "outline"),
            (InteractiveVariant::Ghost, "ghost"),
        ];
        for (variant, name) in cases {
            let states = [
                (InteractiveState::Normal, "normal", false, false),
                (InteractiveState::Hover, "hover", false, false),
                (InteractiveState::Active, "active", false, true),
                (InteractiveState::Disabled, "disabled", true, false),
            ];
            for (expected, state_name, disabled, selected) in states {
                let mut harness = harness_with(|interactive| {
                    interactive
                        .variant(variant)
                        .selected(selected)
                        .disabled(disabled)
                });
                if expected == InteractiveState::Hover {
                    hover(&mut harness);
                }
                assert_eq!(
                    harness.interactive.state(harness.app.app()),
                    expected,
                    "{name}/{state_name} 的状态"
                );
                let theme = light_theme();
                let colors = super::variant_colors(theme.components(), variant);
                let expected_colors = super::state_entry(colors, expected);
                assert_color(
                    patch(&harness).background,
                    expected_colors.background,
                    &format!("{name}/{state_name} 的背景"),
                );
                assert_color(
                    patch(&harness).foreground,
                    expected_colors.foreground,
                    &format!("{name}/{state_name} 的前景"),
                );
            }
        }
    }

    #[test]
    fn a_settled_control_produces_no_further_frames() {
        let mut harness = harness();
        hover(&mut harness);
        let _ = harness.app.drain().expect("frame");
        assert!(
            !harness
                .interactive
                .sync(harness.app.app_mut())
                .expect("sync"),
            "稳态 sync 必须返回 false"
        );
        let record = harness.app.drain().expect("idle frame").clone();
        assert!(!record.rendered, "稳态不得出帧（I3）");
    }

    #[test]
    fn runtime_flags_drive_the_state_machine() {
        let mut harness = harness();
        assert!(harness.interactive.set_loading(harness.app.app_mut(), true));
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Disabled
        );
        assert!(
            harness
                .interactive
                .set_loading(harness.app.app_mut(), false)
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal
        );
        assert!(
            !harness
                .interactive
                .set_loading(harness.app.app_mut(), false),
            "等值写入短路"
        );
    }

    #[test]
    fn force_hover_paints_the_hover_recipe_without_the_pointer() {
        let mut harness = harness_with(|interactive| interactive.force_hover(true));
        let _ = harness.interactive.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Hover,
            "force_hover 必须让状态机停在 Hover"
        );
        let recipe = light_theme().components().interactive.filled.hover;
        assert_color(
            patch(&harness).background,
            recipe.background,
            "强制悬停背景",
        );
        assert!(
            harness
                .interactive
                .set_force_hover(harness.app.app_mut(), false)
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        settle(&mut harness);
        assert_eq!(
            harness.interactive.state(harness.app.app()),
            InteractiveState::Normal,
            "清除 force_hover 后回到 Normal"
        );
    }

    #[test]
    fn the_tooltip_text_is_kept_for_the_tooltip_layer() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let interactive = Interactive::new(app.app_mut(), theme, "tooltip").tooltip_text("Reload");
        assert_eq!(interactive.tooltip(), Some("Reload"));
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = interactive
            .build_bare(app.app_mut(), window, root)
            .expect("build");
        let _ = app.drain().expect("frame");
        assert_eq!(interactive.tooltip(), Some("Reload"));
        assert_eq!(interactive.node(), Some(node));
    }

    #[test]
    fn hovering_repaints_without_marking_layout() {
        let mut harness = harness();
        let point = center(&harness.app, harness.node);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(point, Modifiers::empty()));
        let _ = harness.interactive.sync(harness.app.app_mut());
        let window = harness.app.window_id();
        harness
            .app
            .app_mut()
            .refresh_styles(window)
            .expect("style pass");
        let dirty = harness
            .app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(harness.node)
            .expect("node")
            .dirty();
        assert!(
            dirty.contains(DirtyFlags::PAINT),
            "悬停必须请求重绘（实际 {dirty:?}）"
        );
        assert!(
            !dirty.contains(DirtyFlags::LAYOUT),
            "纯绘制属性不得触发布局（实际 {dirty:?}）"
        );
    }

    #[test]
    fn the_state_transition_is_animated_by_the_engine() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let point = center(&harness.app, harness.node);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(point, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        let normal = light_theme().components().interactive.filled.normal;
        assert_color(
            patch(&harness).background,
            normal.background,
            "观测帧仍画旧状态（与焦点失效前的逐帧视觉一致）",
        );
        assert!(
            !harness.app.app().animations_running(window),
            "观测帧只登记 hover 读取，不启动过渡"
        );
        let _ = harness.interactive.sync(harness.app.app_mut());
        assert!(
            harness.app.app().animations_running(window),
            "状态变化必须注册动画"
        );
        assert!(
            harness.interactive.mix(harness.app.app()) < 0.01,
            "过渡从 mix = 0 开始"
        );
        harness.app.advance(Duration::from_millis(300));
        let _ = harness.app.drain().expect("frame");
        assert!(
            (harness.interactive.mix(harness.app.app()) - 1.0).abs() < 1.0e-4,
            "过渡结束后 mix 必须到达 1（实际 {}）",
            harness.interactive.mix(harness.app.app())
        );
    }

    #[test]
    fn the_control_declares_role_label_and_state_to_a11y() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let interactive = Interactive::new(app.app_mut(), theme, "a11y")
            .label("Save")
            .selected(true);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = interactive
            .build_bare(app.app_mut(), window, root)
            .expect("build");
        let _ = app.drain().expect("frame");
        let snapshot = app.a11y().expect("a11y");
        let record = snapshot.node_for(node).expect("节点进 a11y");
        assert_eq!(
            record.role,
            A11yRole::Button,
            "交互控件默认 a11y 角色是 Button（变异：删掉角色声明 → 红）"
        );
        assert_eq!(record.label_text(), Some("Save"));
        assert_eq!(record.selected, Some(true));
    }

    #[test]
    fn releasing_the_control_reclaims_its_slots() {
        let mut harness = harness();
        let first = harness.interactive.release(harness.app.app_mut());
        assert!(first >= 7, "7 个信号 / 瞬态槽都该被回收（实际 {first}）");
        assert_eq!(harness.interactive.release(harness.app.app_mut()), 0);
    }

    #[test]
    fn the_size_ladder_is_written_into_the_layout_style() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let interactive =
            Interactive::new(app.app_mut(), theme, "size").with_unified_size(UnifiedSize::Large);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = interactive
            .build_bare(app.app_mut(), window, root)
            .expect("build");
        let _ = app.drain().expect("frame");
        let tree = app.app().window(window).expect("window").tree();
        let layout = tree.get(node).expect("node").style();
        assert_eq!(
            layout.inner().size.height,
            Dimension::length(UnifiedSize::Large.h().value())
        );
        assert_eq!(
            layout.inner().padding.left,
            taffy::style::LengthPercentage::length(10.0)
        );
        let bounds = app.probe().bounds(node).expect("bounds");
        assert!(bounds.size.height.value() >= UnifiedSize::Large.h().value() - 0.5);
    }
}
