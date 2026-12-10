use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::Translate;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextOverflow, TextStyle, TextWrap},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{
    controls::{ButtonTone, IconButton},
    kit::{Icon, IconName, UiContext, wire_click_handler},
    theme::{ControlSize, TextRole, Theme},
};
use widget::status::clear_children;

pub const TITLEBAR_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TitleBarAction {
    TogglePeek,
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
    pub venues_open: bool,
    pub settings_open: bool,
}

pub struct TitleBar {
    root: NodeId,
    content_slot: NodeId,
    divider: NodeId,
    left_drag_spacer: Option<NodeId>,
    right_drag_spacer: Option<NodeId>,
    venues_trigger: Option<NodeId>,
    maximize_button: Option<NodeId>,
    actions: Rc<RefCell<Vec<TitleBarAction>>>,
}

impl TitleBar {
    pub fn mount(window: &mut Window, parent: NodeId, theme: &Arc<Theme>) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let visual = titlebar_surface_visual(theme);
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .flex_shrink(0.0),
            visual,
        );
        let content_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT - 1.0))
                .align_center(),
            VisualStyle::default(),
        );
        let divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(theme.palette.divider),
        );
        Self {
            root,
            content_slot,
            divider,
            left_drag_spacer: None,
            right_drag_spacer: None,
            venues_trigger: None,
            maximize_button: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn rebuild(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        state: &TitleBarState,
        tr: &Translate,
    ) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;

        let _ = ctx
            .window
            .tree
            .set_visual_style(self.root, Arc::new(titlebar_surface_visual(theme)));
        let _ = ctx.window.tree.set_visual_style(
            self.divider,
            Arc::new(VisualStyle::default().with_background(p.divider)),
        );

        let left_pad = if state.macos_insets { 78.0 } else { 10.0 };
        let right_pad = if state.macos_insets { 10.0 } else { 0.0 };
        let _ = ctx.window.tree.set_layout_style(
            self.content_slot,
            Arc::new(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(TITLEBAR_HEIGHT - 1.0))
                    .padding(LogicalEdges::new(
                        px(left_pad),
                        px(0.0),
                        px(right_pad),
                        px(0.0),
                    ))
                    .align_center(),
            ),
        );

        clear_children(&mut ctx, self.content_slot);
        self.left_drag_spacer = None;
        self.right_drag_spacer = None;
        self.venues_trigger = None;
        self.maximize_button = None;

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
        mount_workspace_pill(&mut ctx, left_cluster, theme, state, &self.actions);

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
        IconButton::new(IconName::Settings, tr.text("window.settings"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .active(state.settings_open)
            .mount_with(&mut ctx, right_cluster, move || {
                q_settings.borrow_mut().push(TitleBarAction::OpenSettings);
            });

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
                    .height(px(TITLEBAR_HEIGHT - 1.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );

            let q_min = Rc::clone(&self.actions);
            mount_window_control(
                &mut ctx,
                win_controls,
                VisualStyle::default(),
                p.text_secondary,
                IconName::Minimize,
                false,
                move || {
                    q_min.borrow_mut().push(TitleBarAction::Minimize);
                },
            );

            let q_max = Rc::clone(&self.actions);
            let max_node = mount_window_control(
                &mut ctx,
                win_controls,
                VisualStyle::default(),
                p.text_secondary,
                IconName::Maximize,
                state.is_maximized,
                move || {
                    q_max.borrow_mut().push(TitleBarAction::ToggleMaximize);
                },
            );
            self.maximize_button = Some(max_node);

            let q_close = Rc::clone(&self.actions);
            mount_window_control(
                &mut ctx,
                win_controls,
                VisualStyle::default().with_background(p.danger_soft),
                p.danger,
                IconName::Close,
                false,
                move || {
                    q_close.borrow_mut().push(TitleBarAction::CloseWindow);
                },
            );
        }

        ctx.window.mark_scene_dirty();
    }

    pub fn drain_actions(&self) -> Vec<TitleBarAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn venues_trigger_node(&self) -> Option<NodeId> {
        self.venues_trigger
    }

    pub const fn maximize_button_node(&self) -> Option<NodeId> {
        self.maximize_button
    }

    pub fn compute_drag_rects(&self, window: &Window) -> Vec<[i32; 4]> {
        let mut rects = Vec::with_capacity(2);
        for node in [self.left_drag_spacer, self.right_drag_spacer]
            .into_iter()
            .flatten()
        {
            if let Some(geom) = window.tree.geometry(node) {
                let (_, dev) = window.scale.snap_rect(geom.world_rect);
                let w = dev.x1.value() - dev.x0.value();
                let h = dev.y1.value() - dev.y0.value();
                if w > 0 && h > 0 {
                    rects.push([dev.x0.value(), dev.y0.value(), w, h]);
                }
            }
        }
        rects
    }
}

fn titlebar_surface_visual(theme: &Theme) -> VisualStyle {
    VisualStyle::default()
        .with_backdrop_blur(theme.glass.panel_blur)
        .with_background(theme.palette.glass_panel)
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
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
            .with_radius(theme.radius.control),
    );
    let mut chart = ChartContent::default();
    let sw = px(1.5);
    chart.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(3.2), px(2.0)),
            LogicalPoint::new(px(3.2), px(10.0)),
        ],
        sw,
        p.accent,
    )));
    chart.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(8.8), px(2.2)),
            LogicalPoint::new(px(4.2), px(6.0)),
            LogicalPoint::new(px(9.0), px(9.8)),
        ],
        sw,
        p.accent,
    )));
    ctx.mount_chart(
        badge,
        chart,
        LayoutStyle::default()
            .size(px(12.0), px(12.0))
            .flex_shrink(0.0),
    );
}

fn mount_workspace_pill(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    state: &TitleBarState,
    actions: &Rc<RefCell<Vec<TitleBarAction>>>,
) {
    let p = theme.palette;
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
        VisualStyle::default()
            .with_background(p.sunken)
            .with_border(px(1.0), p.divider)
            .with_radius(theme.radius.control),
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    let q = Rc::clone(actions);
    wire_click_handler(ctx, pill, false, move || {
        q.borrow_mut().push(TitleBarAction::TogglePeek);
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
    Icon::new(IconName::ChevronDown)
        .size(px(10.0))
        .color(p.text_muted)
        .mount(ctx, pill);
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
            .with_background(p.sunken)
            .with_border(px(1.0), p.divider)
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
    let mut dot = DiscInstance::new(LogicalPoint::new(px(4.0), px(4.0)), 2.5, dot_color);
    if state.loaded_venues > 0 {
        dot = dot.with_glow(p.glow.beacon_width * 0.65, p.glow.beacon_alpha);
    }
    let mut chart = ChartContent::default();
    chart.layers.push(ChartLayer::Discs(vec![dot]));
    ctx.mount_chart(
        pill,
        chart,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
    );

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

    let mut chart = ChartContent::default();
    chart.layers.push(ChartLayer::Discs(vec![
        DiscInstance::new(LogicalPoint::new(px(3.5), px(3.5)), 2.2, p.info)
            .with_glow(p.glow.beacon_width * 0.55, p.glow.beacon_alpha),
    ]));
    ctx.mount_chart(
        pill,
        chart,
        LayoutStyle::default()
            .size(px(7.0), px(7.0))
            .flex_shrink(0.0),
    );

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
    visual: VisualStyle,
    icon_color: Color,
    icon: IconName,
    restore_glyph: bool,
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
        visual,
    );
    ctx.set_cursor(btn, Cursor::Pointer);
    ctx.set_focusable(btn, FocusPolicy::TabStop);
    wire_click_handler(ctx, btn, false, on_click);
    if restore_glyph {
        mount_restore_icon(ctx, btn, icon_color);
    } else {
        Icon::new(icon)
            .size(px(11.0))
            .color(icon_color)
            .mount(ctx, btn);
    }
    btn
}

fn mount_restore_icon(ctx: &mut UiContext<'_>, parent: NodeId, color: Color) {
    let mut chart = ChartContent::default();
    let sw = px(1.2);
    chart.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(1.5), px(3.5)),
                LogicalPoint::new(px(8.0), px(3.5)),
                LogicalPoint::new(px(8.0), px(9.5)),
                LogicalPoint::new(px(1.5), px(9.5)),
            ],
            sw,
            color,
        )
        .closed(true),
    ));
    chart.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(3.5), px(3.5)),
            LogicalPoint::new(px(3.5), px(1.5)),
            LogicalPoint::new(px(9.8), px(1.5)),
            LogicalPoint::new(px(9.8), px(7.5)),
            LogicalPoint::new(px(8.0), px(7.5)),
        ],
        sw,
        color,
    )));
    ctx.mount_chart(
        parent,
        chart,
        LayoutStyle::default()
            .size(px(11.0), px(11.0))
            .flex_shrink(0.0),
    );
}
