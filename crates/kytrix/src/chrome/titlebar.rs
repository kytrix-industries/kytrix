use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::button::{IconButton, IconButtonHandle, IconButtonStyle},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::StatusBeacon,
    },
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

pub const TITLEBAR_HEIGHT: f32 = 40.0;
pub const TITLEBAR_INSET_X_PX: f32 = 4.0;
pub const TITLEBAR_MACOS_MIN_INSET_X_PX: u16 = 72;
pub const TITLEBAR_TRIGGER_HEIGHT: f32 = ControlSize::Md.height().0;
const TITLEBAR_WIN_BTN_W: f32 = 38.0;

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
    pub macos_traffic_light_inset: Option<u16>,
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
    #[cfg(test)]
    content_slot: NodeId,
    left_cluster: NodeId,
    left_drag_spacer: NodeId,
    right_drag_spacer: NodeId,
    right_cluster: NodeId,
    workspace_trigger: NodeId,
    venues_trigger: NodeId,
    settings_button: Option<IconButtonHandle>,
    minimize_button: Option<NodeId>,
    maximize_button: Option<NodeId>,
    close_button: Option<NodeId>,
    last_sig: Option<TitleBarSignature>,
    actions: Rc<RefCell<Vec<TitleBarAction>>>,
}

impl TitleBar {
    pub fn mount(window: &mut Window, parent: NodeId, theme: &Arc<Theme>) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let actions: Rc<RefCell<Vec<TitleBarAction>>> = Rc::new(RefCell::new(Vec::new()));
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(theme.chrome.titlebar)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let content_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(theme.chrome.titlebar)
                .align_center(),
            VisualStyle::default(),
        );

        let left_wing = ctx.mount_box(
            content_slot,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .height_percent(1.0)
                .align_center(),
            VisualStyle::default(),
        );
        let left_cluster = ctx.mount_box(
            left_wing,
            LayoutStyle::default()
                .row()
                .align_center()
                .padding(LogicalEdges::new(
                    px(TITLEBAR_INSET_X_PX),
                    px(0.0),
                    px(0.0),
                    px(0.0),
                ))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let workspace_trigger = ctx.mount_box(
            left_cluster,
            LayoutStyle::default()
                .row()
                .height(ControlSize::Md.height())
                .max_size(px(220.0), ControlSize::Md.height())
                .padding(LogicalEdges::xy(ControlSize::Md.pad_x(), px(0.0)))
                .align_center()
                .gap(theme.spacing.sm, px(0.0))
                .overflow_hidden(),
            trigger_surface_visual(theme, false),
        );
        ctx.set_cursor(workspace_trigger, Cursor::Pointer);
        ctx.set_focusable(workspace_trigger, FocusPolicy::TabStop);
        let q_ws = Rc::clone(&actions);
        wire_click_handler(&mut ctx, workspace_trigger, false, move || {
            q_ws.borrow_mut().push(TitleBarAction::ToggleWorkspaces);
        });

        let left_drag_spacer = ctx.mount_box(
            left_wing,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(8.0)),
            VisualStyle::default(),
        );

        let center_cluster = ctx.mount_box(
            content_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let venues_trigger = ctx.mount_box(
            center_cluster,
            LayoutStyle::default()
                .row()
                .height(ControlSize::Md.height())
                .padding(LogicalEdges::xy(ControlSize::Md.pad_x(), px(0.0)))
                .align_center()
                .gap(theme.spacing.sm, px(0.0))
                .flex_shrink(0.0),
            trigger_surface_visual(theme, false),
        );
        ctx.set_cursor(venues_trigger, Cursor::Pointer);
        ctx.set_focusable(venues_trigger, FocusPolicy::TabStop);
        let q_venues = Rc::clone(&actions);
        wire_click_handler(&mut ctx, venues_trigger, false, move || {
            q_venues.borrow_mut().push(TitleBarAction::ToggleVenues);
        });

        let right_wing = ctx.mount_box(
            content_slot,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .height_percent(1.0)
                .align_center(),
            VisualStyle::default(),
        );
        let right_drag_spacer = ctx.mount_box(
            right_wing,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(8.0)),
            VisualStyle::default(),
        );
        let right_cluster = ctx.mount_box(
            right_wing,
            LayoutStyle::default()
                .row()
                .align_center()
                .padding(LogicalEdges::new(px(0.0), px(0.0), px(0.0), px(0.0)))
                .gap(px(0.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        Self {
            root,
            #[cfg(test)]
            content_slot,
            left_cluster,
            left_drag_spacer,
            right_drag_spacer,
            right_cluster,
            workspace_trigger,
            venues_trigger,
            settings_button: None,
            minimize_button: None,
            maximize_button: None,
            close_button: None,
            last_sig: None,
            actions,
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
        let prev = self.last_sig.replace(sig);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;

        let theme_changed = prev.as_ref().is_none_or(|old| old.theme != theme.config);
        let locale_changed = prev.as_ref().is_none_or(|old| old.locale != tr.locale());
        let insets_changed = prev.as_ref().is_none_or(|old| {
            old.state.macos_traffic_light_inset != state.macos_traffic_light_inset
        });
        let is_macos = state.macos_traffic_light_inset.is_some();

        if theme_changed {
            ctx.set_visual_style(self.root, VisualStyle::default());
        }

        if insets_changed {
            let left_pad = state
                .macos_traffic_light_inset
                .map_or(TITLEBAR_INSET_X_PX, |inset| {
                    f32::from(inset.max(TITLEBAR_MACOS_MIN_INSET_X_PX))
                });
            let right_pad = if is_macos { TITLEBAR_INSET_X_PX } else { 0.0 };
            let right_gap = if is_macos { theme.spacing.xs } else { px(0.0) };
            ctx.set_layout_style(
                self.left_cluster,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .padding(LogicalEdges::new(px(left_pad), px(0.0), px(0.0), px(0.0)))
                    .flex_shrink(0.0),
            );
            ctx.set_layout_style(
                self.right_cluster,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .padding(LogicalEdges::new(px(0.0), px(0.0), px(right_pad), px(0.0)))
                    .gap(right_gap, px(0.0))
                    .flex_shrink(0.0),
            );
        }

        let ws_changed = theme_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.active_workspace_name != state.active_workspace_name
                    || old.state.workspaces_open != state.workspaces_open
            });
        if ws_changed {
            ctx.set_visual_style(
                self.workspace_trigger,
                trigger_surface_visual(theme, state.workspaces_open),
            );
            ctx.clear_children(self.workspace_trigger);
            mount_workspace_pill_contents(&mut ctx, self.workspace_trigger, theme, state);
        }

        let venues_changed = theme_changed
            || locale_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.loaded_venues != state.loaded_venues
                    || old.state.total_venues != state.total_venues
                    || old.state.venues_open != state.venues_open
            });
        if venues_changed {
            ctx.set_visual_style(
                self.venues_trigger,
                trigger_surface_visual(theme, state.venues_open),
            );
            ctx.clear_children(self.venues_trigger);
            mount_venues_trigger_contents(&mut ctx, self.venues_trigger, theme, state, tr);
        }

        let right_structure_changed = theme_changed
            || locale_changed
            || insets_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.update_badge != state.update_badge
                    || old.state.is_maximized != state.is_maximized
            });
        if right_structure_changed {
            ctx.clear_children(self.right_cluster);
            self.settings_button = None;
            self.minimize_button = None;
            self.maximize_button = None;
            self.close_button = None;

            if let Some(badge) = &state.update_badge {
                mount_update_badge(
                    &mut ctx,
                    self.right_cluster,
                    theme,
                    badge,
                    is_macos,
                    &self.actions,
                );
            }

            let q_settings = Rc::clone(&self.actions);
            let settings_btn = IconButton::new(IconName::Settings, tr.text("window.settings"))
                .style(IconButtonStyle::TintOnly)
                .size(ControlSize::Xs)
                .active(state.settings_open)
                .mount_with(&mut ctx, self.right_cluster, move || {
                    q_settings.borrow_mut().push(TitleBarAction::OpenSettings);
                });
            if !is_macos {
                ctx.set_layout_style(
                    settings_btn.root(),
                    LayoutStyle::default()
                        .row()
                        .width(px(TITLEBAR_WIN_BTN_W))
                        .height(px(TITLEBAR_HEIGHT))
                        .align_center()
                        .justify_center()
                        .flex_shrink(0.0),
                );
            }
            self.settings_button = Some(settings_btn);

            if !is_macos {
                let win_controls = ctx.mount_box(
                    self.right_cluster,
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
        } else if prev
            .as_ref()
            .is_none_or(|old| old.state.settings_open != state.settings_open)
            && let Some(settings_btn) = &mut self.settings_button
        {
            settings_btn.set_active(ctx.window, state.settings_open, theme);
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
        Some(self.workspace_trigger)
    }

    pub const fn venues_trigger_node(&self) -> Option<NodeId> {
        Some(self.venues_trigger)
    }

    pub fn settings_button_node(&self) -> Option<NodeId> {
        self.settings_button.as_ref().map(IconButtonHandle::root)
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
        vec![self.left_drag_spacer, self.right_drag_spacer]
    }

    pub fn compute_drag_rects(&self, window: &Window) -> Vec<[i32; 4]> {
        self.drag_nodes()
            .into_iter()
            .filter_map(|node| window.snapped_device_rect(node))
            .collect()
    }
}

fn trigger_surface_visual(theme: &Theme, open: bool) -> VisualStyle {
    let visual = theme.surface_visual(SurfaceRole::Control);
    if open {
        visual
            .with_background(theme.palette.accent_soft)
            .with_border(px(1.0), theme.palette.accent_border)
    } else {
        visual
    }
}

fn mount_workspace_pill_contents(
    ctx: &mut UiContext<'_>,
    pill: NodeId,
    theme: &Theme,
    state: &TitleBarState,
) {
    let p = theme.palette;
    Icon::new(IconName::Layers)
        .size(IconSize::Sm.px())
        .color(p.text_secondary)
        .mount(ctx, pill);
    let name_style = theme
        .text_style(TextRole::ControlLabel, p.text_primary)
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
        .size(IconSize::Xs.px())
        .color(p.text_muted)
        .mount(ctx, pill);
}

fn mount_venues_trigger_contents(
    ctx: &mut UiContext<'_>,
    pill: NodeId,
    theme: &Theme,
    state: &TitleBarState,
    tr: &Translate,
) {
    let p = theme.palette;
    let dot_color = if state.loaded_venues > 0 {
        p.success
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
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        pill,
        venues_title,
        title_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    let count_style = theme
        .text_style(TextRole::Numeric, p.text_secondary)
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
        .size(IconSize::Xs.px())
        .color(p.text_muted)
        .mount(ctx, pill);
}

fn mount_update_badge(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    badge_label: &SmolStr,
    macos_insets: bool,
    actions: &Rc<RefCell<Vec<TitleBarAction>>>,
) {
    let p = theme.palette;
    let margin_right = if macos_insets {
        px(0.0)
    } else {
        theme.spacing.xs
    };
    let pill = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(ControlSize::Xs.height())
            .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
            .margin(LogicalEdges::new(px(0.0), px(0.0), margin_right, px(0.0)))
            .align_center()
            .gap(theme.spacing.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.info_soft)
            .with_border(px(1.0), p.info_border)
            .with_radius(theme.radius.base),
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
        .text_style(TextRole::CompactLabel, p.info)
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
            .width(px(TITLEBAR_WIN_BTN_W))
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
        .size(IconSize::Xs.px())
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use i18n::{Locale, Translate};
    use smol_str::SmolStr;
    use ui::{
        headless::{HeadlessApp, HeadlessBackend},
        math::{LogicalSize, ScaleFactor, px},
        style::LayoutStyle,
        theme::{SurfaceRole, Theme, ThemeConfig},
        tree::NodeId,
    };

    use super::{
        TITLEBAR_HEIGHT, TITLEBAR_INSET_X_PX, TITLEBAR_MACOS_MIN_INSET_X_PX,
        TITLEBAR_TRIGGER_HEIGHT, TITLEBAR_WIN_BTN_W, TitleBar, TitleBarState,
    };
    use crate::brand::BrandAsset;

    fn subtree_nodes(win: &ui::app::Window, root: NodeId) -> Vec<NodeId> {
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(node) = stack.pop() {
            out.push(node);
            stack.extend(win.children(node));
        }
        out
    }

    fn rects_overlap_x(a: (f32, f32), b: (f32, f32)) -> bool {
        a.0 < b.1 - 0.1 && b.0 < a.1 - 0.1
    }

    #[test]
    fn titlebar_omits_brand_logo_and_keeps_venues_trigger_strictly_centered() {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win_id = headless
            .create_window(
                "TitleBar Center Test",
                LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
                ScaleFactor::ONE,
            )
            .expect("headless window");
        let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
        let i18n_store = i18n_locales::embedded();
        let tr_en = Translate::new(Arc::clone(&i18n_store), Locale::En);
        let tr_zh = Translate::new(i18n_store, Locale::ZhCn);

        let mut bar = {
            let win = headless.window_mut(win_id).expect("win");
            let root = win.root();
            let _ = win.set_layout_style(root, LayoutStyle::default().fill());
            TitleBar::mount(win, root, &theme)
        };

        let cases = [
            ("win_default", "Workspace 1", None, None),
            (
                "win_long_ws",
                "Very Long Workspace Name For Centering Verification",
                None,
                None,
            ),
            ("win_update_badge", "W1", Some("v0.2.0"), None),
            (
                "macos_default",
                "Workspace 1",
                None,
                Some(TITLEBAR_MACOS_MIN_INSET_X_PX),
            ),
            (
                "macos_long_ws_badge",
                "Very Long Workspace Name For Centering Verification",
                Some("v0.2.0"),
                Some(TITLEBAR_MACOS_MIN_INSET_X_PX),
            ),
            ("macos_tahoe_wide_inset", "Workspace 1", None, Some(88)),
        ];

        let brand_ids: Vec<_> = BrandAsset::ALL
            .iter()
            .map(|asset| asset.resource_id())
            .collect();

        for (width, scale_val) in [
            (1024.0_f32, 1.0_f32),
            (1280.0, 1.25),
            (800.0, 1.5),
            (1024.0, 2.0),
        ] {
            let scale = ScaleFactor::new(scale_val);
            {
                let win = headless.window_mut(win_id).expect("win");
                win.resize(LogicalSize::new(px(width), px(TITLEBAR_HEIGHT)), scale);
            }
            for tr in [&tr_en, &tr_zh] {
                for (label, ws_name, badge, macos_traffic_light_inset) in cases {
                    let is_macos = macos_traffic_light_inset.is_some();
                    let state = TitleBarState {
                        active_workspace_name: SmolStr::new(ws_name),
                        loaded_venues: 2,
                        total_venues: 6,
                        update_badge: badge.map(SmolStr::new),
                        is_maximized: false,
                        macos_traffic_light_inset,
                        workspaces_open: false,
                        venues_open: false,
                        settings_open: false,
                    };
                    {
                        let win = headless.window_mut(win_id).expect("win");
                        bar.sync(win, &theme, &state, tr);
                    }
                    headless.step_window(win_id, 16.0).expect("step");

                    let win = headless.window(win_id).expect("win");
                    let brand_count = subtree_nodes(win, bar.root_node())
                        .into_iter()
                        .filter(|&node| {
                            win.image_content(node)
                                .is_some_and(|img| brand_ids.contains(&img.resource_id))
                        })
                        .count();
                    assert_eq!(
                        brand_count, 0,
                        "{label}@{width}x{scale_val}: titlebar must not render brand logo"
                    );

                    let ws_node = bar.workspace_trigger_node().expect("ws");
                    let control_vis = theme.surface_visual(SurfaceRole::Control);
                    assert_eq!(
                        win.visual_style(ws_node).expect("ws vis"),
                        control_vis,
                        "{label}@{width}x{scale_val}: ws rest surface must match Control"
                    );
                    let ws_rect = win.node_geometry(ws_node).expect("ws geom").world_rect;
                    let expected_left = macos_traffic_light_inset
                        .map_or(TITLEBAR_INSET_X_PX, |inset| {
                            f32::from(inset.max(TITLEBAR_MACOS_MIN_INSET_X_PX))
                        });
                    assert!(
                        (ws_rect.origin.x.0 - expected_left).abs() <= 1.0,
                        "{label}@{width}x{scale_val}: ws left={} expected={expected_left}",
                        ws_rect.origin.x.0
                    );
                    assert_eq!(TITLEBAR_HEIGHT, 40.0);
                    assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
                    assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 32.0);
                    let tol = 1.0 / scale.value() + 0.01;
                    let ws_top_gap = ws_rect.origin.y.0;
                    let ws_bottom_gap =
                        TITLEBAR_HEIGHT - (ws_rect.origin.y.0 + ws_rect.size.height.0);
                    assert!(
                        (ws_rect.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() <= tol,
                        "{label}@{width}x{scale_val}: ws height={} expected={TITLEBAR_TRIGGER_HEIGHT}",
                        ws_rect.size.height.0
                    );
                    assert!(
                        (ws_top_gap - TITLEBAR_INSET_X_PX).abs() <= tol
                            && (ws_bottom_gap - TITLEBAR_INSET_X_PX).abs() <= tol,
                        "{label}@{width}x{scale_val}: ws vertical gaps top={ws_top_gap} bottom={ws_bottom_gap} expected={TITLEBAR_INSET_X_PX}"
                    );
                    let ws_children = win.children(ws_node);
                    assert_eq!(ws_children.len(), 3);
                    let ws_leading_rect = win.node_rect(ws_children[0]).expect("ws icon rect");
                    assert!(
                        (ws_leading_rect.size.width.0 - 16.0).abs() <= tol
                            && (ws_leading_rect.size.height.0 - 16.0).abs() <= tol,
                        "{label}@{width}x{scale_val}: ws leading icon must be 16x16, got {ws_leading_rect:?}"
                    );
                    let ws_chevron_rect = win.node_rect(ws_children[2]).expect("ws chevron rect");
                    assert!(
                        (ws_chevron_rect.size.width.0 - 12.0).abs() <= tol
                            && (ws_chevron_rect.size.height.0 - 12.0).abs() <= tol,
                        "{label}@{width}x{scale_val}: ws chevron must be 12x12, got {ws_chevron_rect:?}"
                    );
                    if !is_macos {
                        let tb_dev = win.snapped_device_rect(bar.root_node()).expect("tb dev");
                        let ws_dev = win.snapped_device_rect(ws_node).expect("ws dev");
                        let dev_left = ws_dev[0] - tb_dev[0];
                        let dev_top = ws_dev[1] - tb_dev[1];
                        let dev_bottom = (tb_dev[1] + tb_dev[3]) - (ws_dev[1] + ws_dev[3]);
                        assert!(
                            dev_top.abs_diff(dev_left) <= 1
                                && dev_bottom.abs_diff(dev_left) <= 1
                                && dev_top.abs_diff(dev_bottom) <= 1,
                            "{label}@{width}x{scale_val}: physical margins left={dev_left} top={dev_top} bottom={dev_bottom}"
                        );
                        for btn in [
                            bar.settings_button_node().expect("settings"),
                            bar.minimize_button_node().expect("minimize"),
                            bar.maximize_button_node().expect("maximize"),
                            bar.close_button_node().expect("close"),
                        ] {
                            let br = win.node_geometry(btn).expect("win btn geom").world_rect;
                            assert!(
                                (br.size.width.0 - TITLEBAR_WIN_BTN_W).abs() <= tol
                                    && (br.size.height.0 - TITLEBAR_HEIGHT).abs() <= tol,
                                "{label}@{width}x{scale_val}: right button {br:?} expected {TITLEBAR_WIN_BTN_W}x{TITLEBAR_HEIGHT}"
                            );
                        }
                    }
                    if is_macos {
                        let settings_rect = win
                            .node_geometry(bar.settings_button_node().expect("settings"))
                            .expect("settings geom")
                            .world_rect;
                        let settings_right = settings_rect.origin.x.0 + settings_rect.size.width.0;
                        assert!(
                            (settings_right - (width - TITLEBAR_INSET_X_PX)).abs() <= 1.0,
                            "{label}@{width}x{scale_val}: settings right={settings_right} expected={}",
                            width - TITLEBAR_INSET_X_PX
                        );
                        assert!(
                            (settings_rect.size.width.0 - 24.0).abs() <= tol
                                && (settings_rect.size.height.0 - 24.0).abs() <= tol
                                && (settings_rect.origin.y.0 - 8.0).abs() <= tol,
                            "{label}@{width}x{scale_val}: macOS settings button {settings_rect:?} must be 24x24 centered vertically"
                        );
                    }

                    let venues_node = bar.venues_trigger_node().expect("venues");
                    assert_eq!(
                        win.visual_style(venues_node).expect("venues vis"),
                        control_vis,
                        "{label}@{width}x{scale_val}: venues rest surface must match Control"
                    );
                    let venues_rect = win
                        .node_geometry(venues_node)
                        .expect("venues geom")
                        .world_rect;
                    assert!(
                        (venues_rect.size.height.0 - ws_rect.size.height.0).abs() <= tol
                            && (venues_rect.origin.y.0 - ws_rect.origin.y.0).abs() <= tol,
                        "{label}@{width}x{scale_val}: venues rect {venues_rect:?} must match workspace height/y {ws_rect:?}"
                    );
                    let venues_cx = venues_rect.origin.x.0 + venues_rect.size.width.0 * 0.5;
                    let target_cx = width * 0.5;
                    let delta = venues_cx - target_cx;
                    assert!(
                        delta.abs() <= 0.5 / scale.value() + 0.25,
                        "{label}@{width}x{scale_val}: venues center_x={venues_cx:.2} target={target_cx:.2} delta={delta:+.2}px"
                    );

                    let drag_nodes = bar.drag_nodes();
                    assert_eq!(
                        drag_nodes.len(),
                        2,
                        "{label}@{width}x{scale_val}: expected 2 drag spacers"
                    );
                    let content_children = win.children(bar.content_slot);
                    assert_eq!(content_children.len(), 3);
                    let left_cluster = win.children(content_children[0])[0];
                    let center_cluster = content_children[1];
                    let right_cluster = win.children(content_children[2])[1];
                    if badge.is_some() {
                        let badge_node = win.children(right_cluster)[0];
                        let badge_rect = win
                            .node_geometry(badge_node)
                            .expect("badge geom")
                            .world_rect;
                        assert!(
                            (badge_rect.size.height.0 - 24.0).abs() <= tol
                                && (badge_rect.origin.y.0 - 8.0).abs() <= tol,
                            "{label}@{width}x{scale_val}: update badge {badge_rect:?} must be 24px tall and centered vertically"
                        );
                    }
                    for &drag in &drag_nodes {
                        let dr = win.node_geometry(drag).expect("drag geom").world_rect;
                        assert!(
                            dr.size.width.0 >= 8.0
                                && (dr.size.height.0 - TITLEBAR_HEIGHT).abs() <= 1.0,
                            "{label}@{width}x{scale_val}: unexpected drag rect {dr:?}"
                        );
                        let drag_span = (dr.origin.x.0, dr.origin.x.0 + dr.size.width.0);
                        for cluster in [left_cluster, center_cluster, right_cluster] {
                            let cr = win.node_geometry(cluster).expect("cluster geom").world_rect;
                            let cluster_span = (cr.origin.x.0, cr.origin.x.0 + cr.size.width.0);
                            assert!(
                                !rects_overlap_x(drag_span, cluster_span),
                                "{label}@{width}x{scale_val}: drag spacer {drag_span:?} overlaps cluster {cluster_span:?}"
                            );
                        }
                    }
                }
            }
        }

        let open_state = TitleBarState {
            active_workspace_name: SmolStr::new("Workspace 1"),
            loaded_venues: 2,
            total_venues: 6,
            update_badge: None,
            is_maximized: false,
            macos_traffic_light_inset: None,
            workspaces_open: true,
            venues_open: true,
            settings_open: false,
        };
        {
            let win = headless.window_mut(win_id).expect("win");
            bar.sync(win, &theme, &open_state, &tr_en);
        }
        headless.step_window(win_id, 16.0).expect("step open");
        let win = headless.window(win_id).expect("win");
        let expected_open_vis = theme
            .surface_visual(SurfaceRole::Control)
            .with_background(theme.palette.accent_soft)
            .with_border(px(1.0), theme.palette.accent_border);
        assert_eq!(
            win.visual_style(bar.workspace_trigger_node().expect("ws open"))
                .expect("ws open vis"),
            expected_open_vis
        );
        assert_eq!(
            win.visual_style(bar.venues_trigger_node().expect("venues open"))
                .expect("venues open vis"),
            expected_open_vis
        );
    }
}
