use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::button::{ButtonTone, IconButton},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::{StatusBeacon, VectorGlyph},
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

pub const TITLEBAR_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TitleBarAction {
    ToggleWorkspaces,
    ToggleVenues,
    OpenUpdater,
    OpenSettings,
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBarState {
    pub active_workspace_name: SmolStr,
    pub loaded_venues: usize,
    pub total_venues: usize,
    pub update_badge: Option<SmolStr>,
    pub is_maximized: bool,
    pub macos_insets: bool,
    pub workspaces_open: bool,
    pub venues_open: bool,
    pub settings_open: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct TitleBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    state: TitleBarState,
}

pub struct TitleBar {
    root: NodeId,
    content_slot: NodeId,
    left_drag_spacer: Option<NodeId>,
    right_drag_spacer: Option<NodeId>,
    workspace_trigger: Option<NodeId>,
    venues_trigger: Option<NodeId>,
    settings_button: Option<NodeId>,
    minimize_button: Option<NodeId>,
    maximize_button: Option<NodeId>,
    close_button: Option<NodeId>,
    last_sig: Option<TitleBarSignature>,
    actions: Rc<RefCell<Vec<TitleBarAction>>>,
}

impl TitleBar {
    pub fn mount(window: &mut Window, parent: NodeId, theme: &Arc<Theme>) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let content_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .align_center(),
            VisualStyle::default(),
        );
        Self {
            root,
            content_slot,
            left_drag_spacer: None,
            right_drag_spacer: None,
            workspace_trigger: None,
            venues_trigger: None,
            settings_button: None,
            minimize_button: None,
            maximize_button: None,
            close_button: None,
            last_sig: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        state: &TitleBarState,
        tr: &Translate,
    ) {
        let sig = TitleBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            state: state.clone(),
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_sig = Some(sig);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;

        ctx.set_visual_style(self.root, VisualStyle::default());

        let left_pad = if state.macos_insets { 78.0 } else { 10.0 };
        let right_pad = if state.macos_insets { 10.0 } else { 0.0 };
        ctx.set_layout_style(
            self.content_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .padding(LogicalEdges::new(
                    px(left_pad),
                    px(0.0),
                    px(right_pad),
                    px(0.0),
                ))
                .align_center(),
        );

        ctx.clear_children(self.content_slot);
        self.left_drag_spacer = None;
        self.right_drag_spacer = None;
        self.workspace_trigger = None;
        self.venues_trigger = None;
        self.settings_button = None;
        self.minimize_button = None;
        self.maximize_button = None;
        self.close_button = None;

        let left_cluster = ctx.mount_box(
            self.content_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        mount_brand_monogram(&mut ctx, left_cluster, theme);
        let brand_style = TextStyle::default()
            .with_size(px(11.5))
            .with_weight(700)
            .with_color(p.text_primary)
            .with_wrap(TextWrap::NoWrap);
        ctx.mount_text_styled(
            left_cluster,
            SmolStr::new_static("KYTRIX"),
            brand_style,
            LayoutStyle::default().flex_shrink(0.0),
        );
        ctx.mount_box(
            left_cluster,
            LayoutStyle::default()
                .width(px(1.0))
                .height(px(14.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let workspace_node =
            mount_workspace_pill(&mut ctx, left_cluster, theme, state, &self.actions);
        self.workspace_trigger = Some(workspace_node);

        let left_spacer = ctx.mount_box(
            self.content_slot,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(8.0)),
            VisualStyle::default(),
        );
        self.left_drag_spacer = Some(left_spacer);

        let center_cluster = ctx.mount_box(
            self.content_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let venues_node =
            mount_venues_trigger(&mut ctx, center_cluster, theme, state, tr, &self.actions);
        self.venues_trigger = Some(venues_node);

        let right_spacer = ctx.mount_box(
            self.content_slot,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(8.0)),
            VisualStyle::default(),
        );
        self.right_drag_spacer = Some(right_spacer);

        let right_cluster = ctx.mount_box(
            self.content_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        if let Some(badge) = &state.update_badge {
            mount_update_badge(&mut ctx, right_cluster, theme, badge, &self.actions);
        }

        let q_settings = Rc::clone(&self.actions);
        let settings_node = IconButton::new(IconName::Settings, tr.text("window.settings"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .active(state.settings_open)
            .mount_with(&mut ctx, right_cluster, move || {
                q_settings.borrow_mut().push(TitleBarAction::OpenSettings);
            });
        self.settings_button = Some(settings_node);

        if !state.macos_insets {
            ctx.mount_box(
                right_cluster,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height(px(14.0))
                    .margin(LogicalEdges::xy(px(4.0), px(0.0)))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(p.divider),
            );
            let win_controls = ctx.mount_box(
                right_cluster,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .height(px(TITLEBAR_HEIGHT))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );

            let q_min = Rc::clone(&self.actions);
            let min_node = mount_window_control(
                &mut ctx,
                win_controls,
                p.text_secondary,
                p.text_primary,
                p.text_primary.with_opacity(0.72),
                IconName::Minimize,
                move || {
                    q_min.borrow_mut().push(TitleBarAction::Minimize);
                },
            );
            self.minimize_button = Some(min_node);

            let q_max = Rc::clone(&self.actions);
            let max_node = mount_window_control(
                &mut ctx,
                win_controls,
                p.text_secondary,
                p.text_primary,
                p.text_primary.with_opacity(0.72),
                if state.is_maximized {
                    IconName::Restore
                } else {
                    IconName::Maximize
                },
                move || {
                    q_max.borrow_mut().push(TitleBarAction::ToggleMaximize);
                },
            );
            self.maximize_button = Some(max_node);

            let q_close = Rc::clone(&self.actions);
            let close_node = mount_window_control(
                &mut ctx,
                win_controls,
                p.text_secondary,
                p.danger,
                p.danger.with_opacity(0.75),
                IconName::Close,
                move || {
                    q_close.borrow_mut().push(TitleBarAction::CloseWindow);
                },
            );
            self.close_button = Some(close_node);
        }

        ctx.window.mark_scene_dirty();
    }

    pub fn drain_actions(&self) -> Vec<TitleBarAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn workspace_trigger_node(&self) -> Option<NodeId> {
        self.workspace_trigger
    }

    pub const fn venues_trigger_node(&self) -> Option<NodeId> {
        self.venues_trigger
    }

    pub const fn settings_button_node(&self) -> Option<NodeId> {
        self.settings_button
    }

    pub const fn minimize_button_node(&self) -> Option<NodeId> {
        self.minimize_button
    }

    pub const fn maximize_button_node(&self) -> Option<NodeId> {
        self.maximize_button
    }

    pub const fn close_button_node(&self) -> Option<NodeId> {
        self.close_button
    }

    pub fn drag_nodes(&self) -> Vec<NodeId> {
        [self.left_drag_spacer, self.right_drag_spacer]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn compute_drag_rects(&self, window: &Window) -> Vec<[i32; 4]> {
        self.drag_nodes()
            .into_iter()
            .filter_map(|node| window.snapped_device_rect(node))
            .collect()
    }
}

fn mount_brand_monogram(ctx: &mut UiContext<'_>, parent: NodeId, theme: &Theme) {
    let p = theme.palette;
    let badge = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .size(px(18.0), px(18.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(theme.radius.control),
    );
    VectorGlyph::new(px(12.0), px(12.0), px(1.6), p.on_accent)
        .stroke(
            vec![
                LogicalPoint::new(px(3.2), px(2.0)),
                LogicalPoint::new(px(3.2), px(10.0)),
            ],
            false,
        )
        .stroke(
            vec![
                LogicalPoint::new(px(8.8), px(2.2)),
                LogicalPoint::new(px(4.2), px(6.0)),
                LogicalPoint::new(px(9.0), px(9.8)),
            ],
            false,
        )
        .mount(ctx, badge);
}

fn mount_workspace_pill(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    state: &TitleBarState,
    actions: &Rc<RefCell<Vec<TitleBarAction>>>,
) -> NodeId {
    let p = theme.palette;
    let visual = if state.workspaces_open {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
            .with_radius(theme.radius.control)
    } else {
        VisualStyle::default()
            .with_background(p.content)
            .with_border(px(1.0), p.content_border)
            .with_radius(theme.radius.control)
    };
    let pill = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .max_size(px(188.0), px(22.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(5.0), px(0.0))
            .overflow_hidden(),
        visual,
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    let q = Rc::clone(actions);
    wire_click_handler(ctx, pill, false, move || {
        q.borrow_mut().push(TitleBarAction::ToggleWorkspaces);
    });

    Icon::new(IconName::Layers)
        .size(px(11.0))
        .color(p.text_secondary)
        .mount(ctx, pill);
    let name_style = theme
        .text_style(TextRole::Label, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        pill,
        state.active_workspace_name.clone(),
        name_style,
        LayoutStyle::default().flex_shrink(1.0),
    );
    let chevron = if state.workspaces_open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    Icon::new(chevron)
        .size(px(10.0))
        .color(p.text_muted)
        .mount(ctx, pill);
    pill
}

fn mount_venues_trigger(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    state: &TitleBarState,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<TitleBarAction>>>,
) -> NodeId {
    let p = theme.palette;
    let visual = if state.venues_open {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
            .with_radius(theme.radius.control)
    } else {
        VisualStyle::default()
            .with_background(p.content)
            .with_border(px(1.0), p.content_border)
            .with_radius(theme.radius.control)
    };
    let pill = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .padding(LogicalEdges::xy(px(9.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        visual,
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    let q = Rc::clone(actions);
    wire_click_handler(ctx, pill, false, move || {
        q.borrow_mut().push(TitleBarAction::ToggleVenues);
    });

    let dot_color = if state.loaded_venues > 0 {
        p.market_up
    } else {
        p.text_muted
    };
    StatusBeacon::new(dot_color)
        .diameter(px(8.0))
        .radius(2.5)
        .glow_scale(if state.loaded_venues > 0 { 0.65 } else { 0.0 })
        .mount(ctx, pill);

    let venues_title = tr
        .try_text("window.market_participants.title")
        .unwrap_or_else(|| SmolStr::new_static("Markets"));
    let count = format_smolstr!("{}/{}", state.loaded_venues, state.total_venues);
    let title_style = theme
        .text_style(TextRole::Label, p.text_primary)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        pill,
        venues_title,
        title_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    let count_style = theme
        .text_style(TextRole::Micro, p.text_secondary)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        pill,
        count,
        count_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let chevron = if state.venues_open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    Icon::new(chevron)
        .size(px(10.0))
        .color(p.text_muted)
        .mount(ctx, pill);
    pill
}

fn mount_update_badge(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    badge_label: &SmolStr,
    actions: &Rc<RefCell<Vec<TitleBarAction>>>,
) {
    let p = theme.palette;
    let pill = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(5.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.info_soft)
            .with_border(px(1.0), p.info.with_opacity(0.36))
            .with_radius(theme.radius.control),
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    let q = Rc::clone(actions);
    wire_click_handler(ctx, pill, false, move || {
        q.borrow_mut().push(TitleBarAction::OpenUpdater);
    });

    StatusBeacon::new(p.info)
        .diameter(px(7.0))
        .radius(2.2)
        .glow_scale(0.55)
        .mount(ctx, pill);

    let ts = theme
        .text_style(TextRole::Micro, p.info)
        .with_weight(600)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        pill,
        badge_label.clone(),
        ts,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_window_control(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    rest_color: Color,
    hover_color: Color,
    press_color: Color,
    icon: IconName,
    on_click: impl FnMut() + 'static,
) -> NodeId {
    let btn = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width(px(38.0))
            .height_percent(1.0)
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.set_cursor(btn, Cursor::Pointer);
    ctx.set_focusable(btn, FocusPolicy::TabStop);
    let m = ctx.theme.motion;
    ctx.window.set_state_style(
        btn,
        NodeStateStyle::default()
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
    wire_click_handler(ctx, btn, false, on_click);
    let icon_node = Icon::new(icon)
        .size(px(11.0))
        .color(rest_color)
        .mount(ctx, btn);
    let icon_state = NodeStateStyle::default()
        .with_state_source(btn)
        .with_rest(StateStyleTarget {
            fill: Some(rest_color),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(hover_color),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(press_color),
            ..Default::default()
        })
        .with_durations(m.hover_duration_s, m.press_duration_s);
    ctx.window.set_state_style(icon_node, icon_state);
    btn
}
