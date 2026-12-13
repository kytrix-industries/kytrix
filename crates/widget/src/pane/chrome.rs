use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance},
    color::Color,
    controls::button::{
        Button, ButtonTone, IconButton, IconButtonNodes, IconButtonStyle, IconTintColors,
        icon_tint_state_style,
    },
    event::PointerButton,
    interaction::{
        EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation,
        RoutedEvent,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{OverlayDirection, OverlayTransition, attach_row_motion, wire_click_handler},
        surface::{EmptyState, GlassOverlay, GlassPanel},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    contract::TabHeaderItem,
    follow::{follow_group_colors, follow_group_icon},
    identity::{FollowGroup, PaneId, TabId},
    pane::{drag::DRAG_THRESHOLD_PX, tree::SplitPlacement},
    persistence::SplitOrientation,
    services::LanguageState,
    status::clear_children,
};

pub const PANE_POPOVER_Z_INDEX: i32 = 180;
const SPLIT_MENU_ICON_PX: f32 = 14.0;
const FOLLOW_PICKER_ICON_PX: f32 = 16.0;
const TAB_VENUE_ICON_PX: f32 = 12.0;
const TAB_PICK_ICON_PX: f32 = 11.0;
const TAB_CLOSE_ICON_PX: f32 = 10.0;
const TAB_MAX_WIDTH_PX: f32 = 180.0;

pub const fn venue_brand_icon(venue: market_model::VenueId) -> IconName {
    match venue {
        market_model::VenueId::Binance => IconName::BrandBinance,
        market_model::VenueId::Okx => IconName::BrandOkx,
        market_model::VenueId::Hyperliquid => IconName::BrandHyperliquid,
        market_model::VenueId::Longbridge => IconName::BrandLongbridge,
        market_model::VenueId::Polymarket => IconName::BrandPolymarket,
    }
}

#[derive(Clone, Debug)]
pub enum ChromeAction {
    ActivateTab {
        pane_id: PaneId,
        tab_id: TabId,
    },
    CloseTab {
        pane_id: PaneId,
        tab_id: TabId,
    },
    PinTab {
        pane_id: PaneId,
        tab_id: TabId,
    },
    PickTabInstrument {
        pane_id: PaneId,
        tab_id: TabId,
    },
    RequestAddTab {
        pane_id: PaneId,
    },
    PickedInstrument {
        pane_id: PaneId,
        tab_id: Option<TabId>,
        purpose: crate::services::InstrumentPickerPurpose,
        selection: market_model::InstrumentSelection,
    },
    ToggleFollowPicker {
        pane_id: PaneId,
    },
    SetFollowGroup {
        pane_id: PaneId,
        group: Option<FollowGroup>,
    },
    OpenGallery {
        pane_id: PaneId,
    },
    ToggleSplitMenu {
        pane_id: PaneId,
    },
    SplitPane {
        pane_id: PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
    },
    PopoverDismissed {
        popup_id: PopupId,
    },
    ToggleMaximize {
        pane_id: PaneId,
    },
    ClosePane {
        pane_id: PaneId,
    },
    BeginPaneDrag {
        pane_id: PaneId,
        start_pos: LogicalPoint,
    },
    BeginTabDrag {
        pane_id: PaneId,
        tab_id: TabId,
        start_pos: LogicalPoint,
        current_pos: LogicalPoint,
    },
}

pub type ChromeActionQueue = Rc<RefCell<Vec<ChromeAction>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneChromeNodes {
    pub header_row: NodeId,
    pub drag_handle: NodeId,
    pub drag_icon: NodeId,
    pub follow_button: NodeId,
    pub follow_icon: NodeId,
    pub left_slot: NodeId,
    pub toolbar_slot: NodeId,
    pub chrome_slot: NodeId,
    pub select_widget_button: NodeId,
    pub select_widget_icon: NodeId,
    pub maximize_button: NodeId,
    pub maximize_icon: NodeId,
    pub split_button: NodeId,
    pub split_icon: NodeId,
    pub close_button: NodeId,
    pub close_icon: NodeId,
}

pub struct PaneChrome {
    pub pane_id: PaneId,
    pub container: NodeId,
    pub header_row: NodeId,
    pub drag_handle: NodeId,
    pub drag_icon: NodeId,
    pub follow_button: IconButtonNodes,
    pub left_slot: NodeId,
    pub toolbar_slot: NodeId,
    pub chrome_slot: NodeId,
    pub select_widget: IconButtonNodes,
    pub maximize: IconButtonNodes,
    pub split: IconButtonNodes,
    pub close: IconButtonNodes,
    pub divider: NodeId,
    pub body_slot: NodeId,
    actions: ChromeActionQueue,
    can_close: bool,
    maximized: bool,
    supports_follow: bool,
    follow_group: Option<FollowGroup>,
    follow_menu_open: bool,
    split_menu_open: bool,
    drag_visible: bool,
    follow_visible: bool,
    split_visible: bool,
    close_visible: bool,
    last_rendered_tabs: Option<Vec<TabHeaderItem>>,
}

fn pane_badge_icon_size(dim: LogicalPx) -> LogicalPx {
    if dim.0 <= 20.5 { px(14.0) } else { px(16.0) }
}

fn follow_tint_colors(theme: &Theme, group: Option<FollowGroup>, open: bool) -> IconTintColors {
    match group {
        Some(g) => {
            let fg = follow_group_colors(g).foreground;
            let bright = blend_over(Color::srgb(1.0, 1.0, 1.0, 0.22), fg);
            IconTintColors {
                rest: if open { bright } else { fg },
                hover: bright,
                pressed: fg.with_opacity(0.75),
            }
        }
        None if open => IconTintColors::accent(theme),
        None => IconTintColors::muted(theme),
    }
}

fn follow_a11y_label(lang: &LanguageState, group: Option<FollowGroup>) -> SmolStr {
    let prefix = lang.text("window.pane.follow_group");
    match group {
        Some(g) => format_smolstr!("{prefix} {}", g.number()),
        None => format_smolstr!("{prefix} {}", lang.text("window.pane.follow_none")),
    }
}

fn header_button_layout(dim: LogicalPx) -> LayoutStyle {
    IconButton::button_layout(dim)
}

fn header_row_layout(header_h: LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(header_h)
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn make_follow_button_spec(
    theme: &Theme,
    lang: &LanguageState,
    group: Option<FollowGroup>,
    open: bool,
) -> IconButton {
    let dim = theme.density.control_height(ControlSize::Xs);
    let label = follow_a11y_label(lang, group);
    IconButton::new(follow_group_icon(group), label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .icon_size(pane_badge_icon_size(dim))
        .tint_colors(follow_tint_colors(theme, group, open))
        .tooltip(label)
}

fn make_select_widget_spec(lang: &LanguageState) -> IconButton {
    let label = lang.text("window.pane.select_widget");
    IconButton::new(IconName::CirclesThreePlus, label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .tooltip(label)
}

fn make_maximize_button_spec(lang: &LanguageState, maximized: bool) -> IconButton {
    let (icon, label) = if maximized {
        (IconName::CornersIn, lang.text("window.system.restore"))
    } else {
        (IconName::CornersOut, lang.text("window.system.maximize"))
    };
    IconButton::new(icon, label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .active(false)
        .tooltip(label)
}

fn make_split_button_spec(lang: &LanguageState, open: bool) -> IconButton {
    let label = lang.text("window.pane.split");
    IconButton::new(IconName::SquareSplitHorizontal, label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .active(open)
        .tooltip(label)
}

fn make_close_button_spec(lang: &LanguageState) -> IconButton {
    let label = lang.text("window.pane.close");
    IconButton::new(IconName::Close, label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .tooltip(label)
}

impl PaneChrome {
    #[allow(clippy::too_many_arguments)]
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        pane_id: PaneId,
        actions: ChromeActionQueue,
        lang: &LanguageState,
        supports_follow: bool,
        follow_group: Option<FollowGroup>,
        can_close: bool,
    ) -> Self {
        let container = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0)),
            )
            .mount(ctx, parent);

        let header_h = ctx.theme.density.header_height;
        let dim = ctx.theme.density.control_height(ControlSize::Xs);
        let header_row = ctx.mount_box(
            container,
            header_row_layout(header_h),
            VisualStyle::default(),
        );

        let drag_visible = can_close;
        let drag_label = lang.text("window.pane.drag_handle");
        let drag_handle = ctx.mount_box(
            header_row,
            if drag_visible {
                header_button_layout(dim)
            } else {
                LayoutStyle::default().display_none()
            },
            VisualStyle::default().with_radius(ctx.theme.radius.control),
        );
        ctx.set_a11y(
            drag_handle,
            accesskit::Role::Button,
            drag_label.clone(),
            None,
        );
        ctx.set_tooltip(drag_handle, drag_label);
        ctx.set_cursor(drag_handle, Cursor::Grab);
        let motion = ctx.theme.motion;
        ctx.window.set_state_style(
            drag_handle,
            NodeStateStyle::default()
                .with_focus_ring(ctx.theme.focus_ring())
                .with_durations(motion.hover_duration_s, motion.press_duration_s),
        );
        let drag_colors = IconTintColors::muted(&ctx.theme);
        let drag_icon = Icon::new(IconName::DotsSixVertical)
            .size(pane_badge_icon_size(dim))
            .color(drag_colors.rest)
            .mount(ctx, drag_handle);
        ctx.window.set_pointer_transparent(drag_icon, true);
        ctx.window.set_state_style(
            drag_icon,
            icon_tint_state_style(&ctx.theme, drag_handle, drag_colors),
        );
        wire_pane_drag_handle(ctx, drag_handle, pane_id.clone(), Rc::clone(&actions));

        let q_follow = Rc::clone(&actions);
        let pid_follow = pane_id.clone();
        let follow_button = make_follow_button_spec(&ctx.theme, lang, follow_group, false)
            .mount_with_nodes(ctx, header_row, move || {
                q_follow
                    .borrow_mut()
                    .push(ChromeAction::ToggleFollowPicker {
                        pane_id: pid_follow.clone(),
                    });
            });
        ctx.window
            .set_a11y_expanded(follow_button.button, Some(false));
        if !supports_follow {
            ctx.set_layout_style(follow_button.button, LayoutStyle::default().display_none());
        }

        let left_slot = ctx.mount_box(
            header_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .gap(px(3.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.enable_scroll(left_slot, ScrollAxes::Horizontal);

        let toolbar_slot = ctx.mount_box(
            header_row,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );

        let chrome_slot = ctx.mount_box(
            header_row,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(px(2.0), px(0.0)),
            VisualStyle::default(),
        );

        let q_gal = Rc::clone(&actions);
        let pid_gal = pane_id.clone();
        let select_widget =
            make_select_widget_spec(lang).mount_with_nodes(ctx, chrome_slot, move || {
                q_gal.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid_gal.clone(),
                });
            });

        let q_max = Rc::clone(&actions);
        let pid_max = pane_id.clone();
        let maximize =
            make_maximize_button_spec(lang, false).mount_with_nodes(ctx, chrome_slot, move || {
                q_max.borrow_mut().push(ChromeAction::ToggleMaximize {
                    pane_id: pid_max.clone(),
                });
            });

        let q_split = Rc::clone(&actions);
        let pid_split = pane_id.clone();
        let split =
            make_split_button_spec(lang, false).mount_with_nodes(ctx, chrome_slot, move || {
                q_split.borrow_mut().push(ChromeAction::ToggleSplitMenu {
                    pane_id: pid_split.clone(),
                });
            });
        ctx.window.set_a11y_expanded(split.button, Some(false));

        let q_close = Rc::clone(&actions);
        let pid_close = pane_id.clone();
        let close = make_close_button_spec(lang).mount_with_nodes(ctx, chrome_slot, move || {
            q_close.borrow_mut().push(ChromeAction::ClosePane {
                pane_id: pid_close.clone(),
            });
        });
        if !can_close {
            ctx.set_layout_style(close.button, LayoutStyle::default().display_none());
        }

        let divider_color = ctx.theme.palette.divider;
        let divider = ctx.mount_box(
            container,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let body_slot = ctx.mount_box(
            container,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        Self {
            pane_id,
            container,
            header_row,
            drag_handle,
            drag_icon,
            follow_button,
            left_slot,
            toolbar_slot,
            chrome_slot,
            select_widget,
            maximize,
            split,
            close,
            divider,
            body_slot,
            actions,
            can_close,
            maximized: false,
            supports_follow,
            follow_group,
            follow_menu_open: false,
            split_menu_open: false,
            drag_visible,
            follow_visible: supports_follow,
            split_visible: true,
            close_visible: can_close,
            last_rendered_tabs: None,
        }
    }

    pub const fn nodes(&self) -> PaneChromeNodes {
        PaneChromeNodes {
            header_row: self.header_row,
            drag_handle: self.drag_handle,
            drag_icon: self.drag_icon,
            follow_button: self.follow_button.button,
            follow_icon: self.follow_button.icon,
            left_slot: self.left_slot,
            toolbar_slot: self.toolbar_slot,
            chrome_slot: self.chrome_slot,
            select_widget_button: self.select_widget.button,
            select_widget_icon: self.select_widget.icon,
            maximize_button: self.maximize.button,
            maximize_icon: self.maximize.icon,
            split_button: self.split.button,
            split_icon: self.split.icon,
            close_button: self.close.button,
            close_icon: self.close.icon,
        }
    }

    pub fn set_morph_surface(&self, ctx: &mut UiContext<'_>, stripped: bool) {
        let visual = if stripped {
            VisualStyle::default()
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn set_floating_drag_surface(&self, ctx: &mut UiContext<'_>, floating: bool) {
        let visual = if floating {
            let p = ctx.theme.palette;
            let solid_glass = blend_over(p.glass_panel, p.canvas);
            VisualStyle::default()
                .with_background(solid_glass)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.panel)
                .with_shadow(p.overlay_shadow)
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn set_transition_surface(&self, ctx: &mut UiContext<'_>, transitioning: bool) {
        let visual = if transitioning {
            let p = ctx.theme.palette;
            let solid_glass = blend_over(p.glass_panel, p.canvas);
            VisualStyle::default()
                .with_background(solid_glass)
                .with_radius(ctx.theme.radius.panel)
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn refresh_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = Arc::clone(&ctx.theme);
        let dim = theme.density.control_height(ControlSize::Xs);
        ctx.set_visual_style(
            self.container,
            theme.surface_visual(SurfaceRole::GlassPanel),
        );
        ctx.set_layout_style(
            self.header_row,
            header_row_layout(theme.density.header_height),
        );
        ctx.set_visual_style(
            self.divider,
            VisualStyle::default().with_background(theme.palette.divider),
        );

        ctx.set_visual_style(
            self.drag_handle,
            VisualStyle::default().with_radius(theme.radius.control),
        );
        let drag_label = lang.text("window.pane.drag_handle");
        ctx.window
            .set_a11y_label(self.drag_handle, drag_label.clone());
        ctx.window.set_tooltip(self.drag_handle, Some(drag_label));
        let motion = theme.motion;
        ctx.window.set_state_style(
            self.drag_handle,
            NodeStateStyle::default()
                .with_focus_ring(theme.focus_ring())
                .with_durations(motion.hover_duration_s, motion.press_duration_s),
        );
        if self.drag_visible {
            ctx.set_layout_style(self.drag_handle, header_button_layout(dim));
        }
        let drag_icon_sz = pane_badge_icon_size(dim);
        let _ = ctx.window.set_layout_style(
            self.drag_icon,
            LayoutStyle::default()
                .size(drag_icon_sz, drag_icon_sz)
                .flex_shrink(0.0),
        );
        let drag_colors = IconTintColors::muted(&theme);
        Icon::new(IconName::DotsSixVertical)
            .size(drag_icon_sz)
            .color(drag_colors.rest)
            .update_node(ctx.window, self.drag_icon, drag_colors.rest);
        ctx.window.set_state_style(
            self.drag_icon,
            icon_tint_state_style(&theme, self.drag_handle, drag_colors),
        );

        make_follow_button_spec(&theme, lang, self.follow_group, self.follow_menu_open)
            .apply_in_place(ctx.window, &theme, self.follow_button);

        make_select_widget_spec(lang).apply_in_place(ctx.window, &theme, self.select_widget);

        make_maximize_button_spec(lang, self.maximized).apply_in_place(
            ctx.window,
            &theme,
            self.maximize,
        );

        make_split_button_spec(lang, self.split_menu_open)
            .apply_in_place(ctx.window, &theme, self.split);

        make_close_button_spec(lang).apply_in_place(ctx.window, &theme, self.close);
    }

    pub fn set_can_close(&mut self, ctx: &mut UiContext<'_>, can_close: bool) {
        if self.can_close == can_close {
            return;
        }
        self.can_close = can_close;
        self.sync_action_buttons(ctx);
    }

    pub fn set_maximized(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        maximized: bool,
    ) {
        if self.maximized == maximized {
            return;
        }
        self.maximized = maximized;
        make_maximize_button_spec(lang, maximized).apply_in_place(
            ctx.window,
            &ctx.theme,
            self.maximize,
        );
        self.sync_action_buttons(ctx);
    }

    pub fn set_follow_state(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        supports_follow: bool,
        follow_group: Option<FollowGroup>,
    ) {
        let group = if supports_follow { follow_group } else { None };
        if self.supports_follow == supports_follow && self.follow_group == group {
            return;
        }
        self.supports_follow = supports_follow;
        self.follow_group = group;
        if !supports_follow {
            self.follow_menu_open = false;
            ctx.window
                .set_a11y_expanded(self.follow_button.button, Some(false));
        }
        self.sync_action_buttons(ctx);
        if supports_follow {
            make_follow_button_spec(&ctx.theme, lang, group, self.follow_menu_open).apply_in_place(
                ctx.window,
                &ctx.theme,
                self.follow_button,
            );
        }
    }

    pub fn set_follow_menu_open(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        open: bool,
    ) {
        if self.follow_menu_open == open {
            return;
        }
        self.follow_menu_open = open;
        ctx.window
            .set_a11y_expanded(self.follow_button.button, Some(open));
        if self.supports_follow {
            make_follow_button_spec(&ctx.theme, lang, self.follow_group, open).apply_in_place(
                ctx.window,
                &ctx.theme,
                self.follow_button,
            );
        }
    }

    pub fn set_split_menu_open(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        open: bool,
    ) {
        if self.split_menu_open == open {
            return;
        }
        self.split_menu_open = open;
        ctx.window.set_a11y_expanded(self.split.button, Some(open));
        make_split_button_spec(lang, open).apply_in_place(ctx.window, &ctx.theme, self.split);
    }

    pub fn mark_follow_menu_closed_state(&mut self) {
        self.follow_menu_open = false;
    }

    pub fn mark_split_menu_closed_state(&mut self) {
        self.split_menu_open = false;
    }

    fn sync_action_buttons(&mut self, ctx: &mut UiContext<'_>) {
        let dim = ctx.theme.density.control_height(ControlSize::Xs);
        let show_drag = !self.maximized && self.can_close;
        let show_follow = self.supports_follow;
        let show_split = !self.maximized;
        let show_close = !self.maximized && self.can_close;

        if self.drag_visible != show_drag {
            self.drag_visible = show_drag;
            ctx.set_layout_style(
                self.drag_handle,
                if show_drag {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.follow_visible != show_follow {
            self.follow_visible = show_follow;
            ctx.set_layout_style(
                self.follow_button.button,
                if show_follow {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.split_visible != show_split {
            self.split_visible = show_split;
            ctx.set_layout_style(
                self.split.button,
                if show_split {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.close_visible != show_close {
            self.close_visible = show_close;
            ctx.set_layout_style(
                self.close.button,
                if show_close {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
    }

    pub fn render_title_header(&mut self, ctx: &mut UiContext<'_>, icon: IconName, title: SmolStr) {
        self.last_rendered_tabs = None;
        clear_children(ctx, self.left_slot);
        let title_row = ctx.mount_box(
            self.left_slot,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .align_center()
                .gap(px(6.0), px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        Icon::new(icon)
            .size(px(13.0))
            .color(ctx.theme.palette.text_secondary)
            .mount(ctx, title_row);
        ctx.mount_text(
            title_row,
            title,
            TextRole::PanelTitle,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }

    pub fn tabs_changed(&self, tabs: &[TabHeaderItem]) -> bool {
        self.last_rendered_tabs.as_deref() != Some(tabs)
    }

    pub fn sync_tab_strip(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        tabs: Vec<TabHeaderItem>,
    ) -> bool {
        if !self.tabs_changed(&tabs) {
            return false;
        }
        self.render_tab_strip(ctx, lang, tabs);
        true
    }

    pub fn render_tab_strip(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        tabs: Vec<TabHeaderItem>,
    ) {
        self.last_rendered_tabs = Some(tabs);
        clear_children(ctx, self.left_slot);
        let tab_h = px(22.0);
        let tabs = self.last_rendered_tabs.as_deref().unwrap_or(&[]);
        let can_drag_out = tabs.len() > 1;
        for tab in tabs {
            let (vis, fg) = if tab.active {
                (
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.control)
                        .with_radius(ctx.theme.radius.control),
                    if tab.pinned {
                        ctx.theme.palette.text_primary
                    } else {
                        ctx.theme.palette.accent
                    },
                )
            } else {
                (
                    VisualStyle::default().with_radius(ctx.theme.radius.control),
                    if tab.pinned {
                        ctx.theme.palette.text_muted
                    } else {
                        ctx.theme.palette.accent.with_opacity(0.75)
                    },
                )
            };
            let pill = ctx.mount_box(
                self.left_slot,
                LayoutStyle::default()
                    .column()
                    .height(tab_h)
                    .max_size(px(TAB_MAX_WIDTH_PX), tab_h)
                    .flex_shrink(0.0)
                    .justify_between()
                    .overflow_hidden(),
                vis,
            );
            ctx.set_a11y(pill, accesskit::Role::Tab, tab.label.clone(), None);
            ctx.set_focusable(pill, FocusPolicy::TabStop);
            ctx.set_cursor(pill, Cursor::Pointer);

            let row = ctx.mount_box(
                pill,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(row, true);

            if !tab.pinned {
                let mut dot_chart = ChartContent::default();
                dot_chart
                    .layers
                    .push(ChartLayer::Discs(vec![DiscInstance::new(
                        LogicalPoint::new(px(2.5), px(2.5)),
                        2.0,
                        ctx.theme.palette.accent,
                    )]));
                let dot = ctx.mount_chart(
                    row,
                    dot_chart,
                    LayoutStyle::default()
                        .size(px(5.0), px(5.0))
                        .flex_shrink(0.0),
                );
                ctx.window.set_pointer_transparent(dot, true);
            }

            if let Some(sel) = &tab.selection {
                let venue_icon = Icon::new(venue_brand_icon(sel.listing.route.venue))
                    .size(px(TAB_VENUE_ICON_PX))
                    .color(fg)
                    .mount(ctx, row);
                ctx.window.set_pointer_transparent(venue_icon, true);
            }

            let mut ts = ctx.theme.text_style(TextRole::Label, fg);
            ts.font_size = px(11.0);
            ts.tabular_nums = true;
            ts.wrap = ui::text::shaper::TextWrap::NoWrap;
            ts.overflow = ui::text::shaper::TextOverflow::Ellipsis;
            ts.max_lines = Some(1);
            let label_node = ctx.mount_text_styled(
                row,
                tab.label.clone(),
                ts,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            ctx.window.set_pointer_transparent(label_node, true);

            if tab.active {
                let q_pick = Rc::clone(&self.actions);
                let pid_pick = self.pane_id.clone();
                let tid_pick = tab.id.clone();
                let pick_label = lang.text("window.pane.select_instrument");
                let pick_btn = ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .row()
                        .size(px(14.0), px(14.0))
                        .align_center()
                        .justify_center()
                        .flex_shrink(0.0),
                    VisualStyle::default().with_radius(ctx.theme.radius.micro),
                );
                ctx.set_cursor(pick_btn, Cursor::Pointer);
                ctx.set_a11y(pick_btn, accesskit::Role::Button, pick_label.clone(), None);
                ctx.set_tooltip(pick_btn, pick_label);
                let pick_colors = IconTintColors::muted(&ctx.theme);
                let pick_icon = Icon::new(IconName::Coins)
                    .size(px(TAB_PICK_ICON_PX))
                    .color(pick_colors.rest)
                    .mount(ctx, pick_btn);
                ctx.window.set_pointer_transparent(pick_icon, true);
                ctx.window.set_state_style(
                    pick_icon,
                    icon_tint_state_style(&ctx.theme, pick_btn, pick_colors),
                );
                ctx.window
                    .on_event(pick_btn, EventPhase::Target, move |ev, _| {
                        if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                            Propagation::Stop
                        } else {
                            Propagation::Continue
                        }
                    });
                wire_click_handler(ctx, pick_btn, false, move || {
                    q_pick.borrow_mut().push(ChromeAction::PickTabInstrument {
                        pane_id: pid_pick.clone(),
                        tab_id: tid_pick.clone(),
                    });
                });
            }

            let q_close = Rc::clone(&self.actions);
            let pid_close = self.pane_id.clone();
            let tid_close = tab.id.clone();
            let close_x = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .size(px(14.0), px(14.0))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default().with_radius(ctx.theme.radius.micro),
            );
            ctx.set_cursor(close_x, Cursor::Pointer);
            let close_x_colors = IconTintColors::muted(&ctx.theme);
            let close_x_icon = Icon::new(IconName::Close)
                .size(px(TAB_CLOSE_ICON_PX))
                .color(close_x_colors.rest)
                .mount(ctx, close_x);
            ctx.window.set_pointer_transparent(close_x_icon, true);
            ctx.window.set_state_style(
                close_x_icon,
                icon_tint_state_style(&ctx.theme, close_x, close_x_colors),
            );
            ctx.window
                .on_event(close_x, EventPhase::Target, move |ev, _| {
                    if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            wire_click_handler(ctx, close_x, false, move || {
                q_close.borrow_mut().push(ChromeAction::CloseTab {
                    pane_id: pid_close.clone(),
                    tab_id: tid_close.clone(),
                });
            });

            if tab.active {
                let underline = ctx.mount_box(
                    pill,
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.5))
                        .flex_shrink(0.0),
                    VisualStyle::default().with_background(ctx.theme.palette.accent),
                );
                ctx.window.set_pointer_transparent(underline, true);
            }

            let q_act = Rc::clone(&self.actions);
            let pid_act = self.pane_id.clone();
            let tid_act = tab.id.clone();
            let is_unpinned = !tab.pinned;
            let is_active = tab.active;
            wire_click_handler(ctx, pill, false, move || {
                if is_active && is_unpinned {
                    q_act.borrow_mut().push(ChromeAction::PinTab {
                        pane_id: pid_act.clone(),
                        tab_id: tid_act.clone(),
                    });
                } else {
                    q_act.borrow_mut().push(ChromeAction::ActivateTab {
                        pane_id: pid_act.clone(),
                        tab_id: tid_act.clone(),
                    });
                }
            });

            if can_drag_out {
                let q_drag = Rc::clone(&self.actions);
                let pid_drag = self.pane_id.clone();
                let tid_drag = tab.id.clone();
                let drag_start = Rc::new(Cell::new(None::<LogicalPoint>));
                ctx.window
                    .on_event(pill, EventPhase::Target, move |ev, win| {
                        match ev.event {
                            RoutedEvent::PointerDown {
                                position,
                                button: PointerButton::Primary,
                                ..
                            } => {
                                drag_start.set(Some(position));
                                win.capture_pointer(pill);
                            }
                            RoutedEvent::PointerMove { position, .. } => {
                                if let Some(start) = drag_start.get() {
                                    let dx = position.x.value() - start.x.value();
                                    let dy = position.y.value() - start.y.value();
                                    if dx * dx + dy * dy >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                                        drag_start.set(None);
                                        win.capture_pointer_with_cursor(pill, Cursor::Grabbing);
                                        q_drag.borrow_mut().push(ChromeAction::BeginTabDrag {
                                            pane_id: pid_drag.clone(),
                                            tab_id: tid_drag.clone(),
                                            start_pos: start,
                                            current_pos: position,
                                        });
                                    }
                                }
                            }
                            RoutedEvent::PointerUp {
                                button: PointerButton::Primary,
                                ..
                            }
                            | RoutedEvent::PointerCancel => {
                                drag_start.set(None);
                            }
                            _ => {}
                        }
                        Propagation::Continue
                    });
            }
        }

        let q_add = Rc::clone(&self.actions);
        let pid_add = self.pane_id.clone();
        let add_label = lang.text("window.pane.add_tab");
        IconButton::new(IconName::Plus, add_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(add_label)
            .mount_with(ctx, self.left_slot, move || {
                q_add.borrow_mut().push(ChromeAction::RequestAddTab {
                    pane_id: pid_add.clone(),
                });
            });
    }

    pub fn render_empty_body(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.last_rendered_tabs = None;
        clear_children(ctx, self.body_slot);
        let empty_box = EmptyState::new(lang.text("widget.empty.title"))
            .description(lang.text("widget.empty.hint"))
            .icon(Some(IconName::Grid))
            .mount(ctx, self.body_slot);
        let q = Rc::clone(&self.actions);
        let pid = self.pane_id.clone();
        Button::new(lang.text("widget.empty.choose"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Grid)
            .mount_with(ctx, empty_box, move || {
                q.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid.clone(),
                });
            });
    }
}

fn wire_pane_drag_handle(
    ctx: &mut UiContext<'_>,
    handle: NodeId,
    pane_id: PaneId,
    actions: ChromeActionQueue,
) {
    ctx.window
        .on_event(handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } = ev.event
            {
                win.capture_pointer_with_cursor(handle, Cursor::Grabbing);
                actions.borrow_mut().push(ChromeAction::BeginPaneDrag {
                    pane_id: pane_id.clone(),
                    start_pos: position,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

pub fn mount_follow_picker_popover(
    ctx: &mut UiContext<'_>,
    trigger: IconButtonNodes,
    pane_id: PaneId,
    current: Option<FollowGroup>,
    lang: &LanguageState,
    actions: ChromeActionQueue,
) -> (NodeId, PopupId) {
    let anchor = ctx.window.node_screen_rect(trigger.button);
    let root = ctx.window.root();
    let overlay = GlassOverlay::new()
        .z_index(PANE_POPOVER_Z_INDEX)
        .layout(
            LayoutStyle::default()
                .absolute()
                .inset_xy(
                    anchor.origin.x,
                    px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
                )
                .column()
                .width(px(136.0))
                .padding(LogicalEdges::all(px(6.0)))
                .gap(px(0.0), px(4.0)),
        )
        .mount(ctx, root);
    OverlayTransition::animate_enter(ctx, overlay, OverlayDirection::FromTop);
    ctx.set_a11y(
        overlay,
        accesskit::Role::Menu,
        lang.text("window.pane.follow_group"),
        None,
    );
    ctx.set_popup_root(overlay, true);

    let header = ctx.mount_box(
        overlay,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(4.0), px(2.0)))
            .align_center(),
        VisualStyle::default(),
    );
    ctx.mount_text(
        header,
        lang.text("window.pane.follow_group"),
        TextRole::Micro,
        ctx.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let none_active = current.is_none();
    let none_bg = if none_active {
        ctx.theme.palette.accent_soft
    } else {
        Color::TRANSPARENT
    };
    let none_vis = if none_active {
        VisualStyle::default()
            .with_background(none_bg)
            .with_border(px(1.0), ctx.theme.palette.accent_border)
            .with_radius(ctx.theme.radius.control)
    } else {
        VisualStyle::default()
            .with_background(none_bg)
            .with_radius(ctx.theme.radius.control)
    };
    let none_row = ctx.mount_box(
        overlay,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(26.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0)),
        none_vis,
    );
    ctx.set_cursor(none_row, Cursor::Pointer);
    ctx.set_focusable(none_row, FocusPolicy::TabStop);
    ctx.set_a11y(
        none_row,
        accesskit::Role::MenuItem,
        lang.text("window.pane.follow_none"),
        None,
    );
    attach_row_motion(ctx, none_row, none_bg, false);
    let none_icon = Icon::new(IconName::SquareLogo)
        .size(px(FOLLOW_PICKER_ICON_PX))
        .color(if none_active {
            ctx.theme.palette.accent
        } else {
            ctx.theme.palette.text_muted
        })
        .mount(ctx, none_row);
    ctx.window.set_pointer_transparent(none_icon, true);
    let mut none_ts = ctx.theme.text_style(
        TextRole::Label,
        if none_active {
            ctx.theme.palette.accent
        } else {
            ctx.theme.palette.text_primary
        },
    );
    none_ts.wrap = TextWrap::NoWrap;
    let none_txt = ctx.mount_text_styled(
        none_row,
        lang.text("window.pane.follow_none"),
        none_ts,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(none_txt, true);
    let q_none = Rc::clone(&actions);
    let pid_none = pane_id.clone();
    wire_click_handler(ctx, none_row, false, move || {
        q_none.borrow_mut().push(ChromeAction::SetFollowGroup {
            pane_id: pid_none.clone(),
            group: None,
        });
    });

    for chunk in FollowGroup::ALL.chunks(3) {
        let row = ctx.mount_box(
            overlay,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        for &group in chunk {
            let colors = follow_group_colors(group);
            let active = current == Some(group);
            let rest_bg = if active {
                colors.dot.with_opacity(0.22)
            } else {
                Color::TRANSPARENT
            };
            let vis = if active {
                VisualStyle::default()
                    .with_background(rest_bg)
                    .with_border(px(1.0), colors.dot)
                    .with_radius(ctx.theme.radius.control)
            } else {
                VisualStyle::default()
                    .with_background(rest_bg)
                    .with_radius(ctx.theme.radius.control)
            };
            let tile = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .height(px(28.0))
                    .align_center()
                    .justify_center(),
                vis,
            );
            ctx.set_cursor(tile, Cursor::Pointer);
            ctx.set_focusable(tile, FocusPolicy::TabStop);
            ctx.set_a11y(
                tile,
                accesskit::Role::MenuItem,
                follow_a11y_label(lang, Some(group)),
                None,
            );
            attach_row_motion(ctx, tile, rest_bg, false);
            let tile_icon = Icon::new(follow_group_icon(Some(group)))
                .size(px(FOLLOW_PICKER_ICON_PX))
                .color(colors.foreground)
                .mount(ctx, tile);
            ctx.window.set_pointer_transparent(tile_icon, true);

            let q = Rc::clone(&actions);
            let pid = pane_id.clone();
            wire_click_handler(ctx, tile, false, move || {
                q.borrow_mut().push(ChromeAction::SetFollowGroup {
                    pane_id: pid.clone(),
                    group: Some(group),
                });
            });
        }
    }

    let dismiss_theme = Arc::clone(&ctx.theme);
    let dismiss_spec = make_follow_button_spec(&ctx.theme, lang, current, false);
    let dismiss_actions = Rc::clone(&actions);
    let popup_id = ctx.window.open_owned_popup(
        overlay,
        trigger.button,
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor,
            side: PopupSide::Bottom,
            align: PopupAlign::Start,
            offset: 4.0,
            margin: 6.0,
        }),
        Some(Box::new(move |pid, win: &mut Window| {
            dismiss_spec.apply_in_place(win, &dismiss_theme, trigger);
            win.set_a11y_expanded(trigger.button, Some(false));
            OverlayTransition::animate_exit_and_remove(
                win,
                overlay,
                &dismiss_theme,
                OverlayDirection::FromTop,
            );
            dismiss_actions
                .borrow_mut()
                .push(ChromeAction::PopoverDismissed { popup_id: pid });
        })),
    );
    (overlay, popup_id)
}

pub fn mount_split_menu_popover(
    ctx: &mut UiContext<'_>,
    trigger: IconButtonNodes,
    pane_id: PaneId,
    lang: &LanguageState,
    actions: ChromeActionQueue,
) -> (NodeId, PopupId) {
    let anchor = ctx.window.node_screen_rect(trigger.button);
    let root = ctx.window.root();
    let overlay = GlassOverlay::new()
        .z_index(PANE_POPOVER_Z_INDEX)
        .layout(
            LayoutStyle::default()
                .absolute()
                .inset_xy(
                    anchor.origin.x,
                    px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
                )
                .column()
                .min_width(px(176.0))
                .padding(LogicalEdges::all(px(4.0)))
                .gap(px(0.0), px(2.0)),
        )
        .mount(ctx, root);
    OverlayTransition::animate_enter(ctx, overlay, OverlayDirection::FromTop);
    ctx.set_a11y(
        overlay,
        accesskit::Role::Menu,
        lang.text("window.pane.split"),
        None,
    );
    ctx.set_popup_root(overlay, true);

    let items = [
        (
            IconName::ColumnsPlusRight,
            "window.pane.split_keep_left",
            SplitOrientation::Horizontal,
            SplitPlacement::After,
        ),
        (
            IconName::ColumnsPlusLeft,
            "window.pane.split_keep_right",
            SplitOrientation::Horizontal,
            SplitPlacement::Before,
        ),
        (
            IconName::RowsPlusBottom,
            "window.pane.split_keep_top",
            SplitOrientation::Vertical,
            SplitPlacement::After,
        ),
        (
            IconName::RowsPlusTop,
            "window.pane.split_keep_bottom",
            SplitOrientation::Vertical,
            SplitPlacement::Before,
        ),
    ];

    let row_h = ctx.theme.density.row_height;
    let p = ctx.theme.palette;
    for (icon, key, orientation, placement) in items {
        let label = lang.text(key);
        let row = ctx.mount_box(
            overlay,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(row_h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default().with_radius(ctx.theme.radius.control),
        );
        ctx.set_cursor(row, Cursor::Pointer);
        ctx.set_focusable(row, FocusPolicy::TabStop);
        ctx.set_a11y(row, accesskit::Role::MenuItem, label.clone(), None);
        attach_row_motion(ctx, row, Color::TRANSPARENT, false);

        let item_icon = Icon::new(icon)
            .size(px(SPLIT_MENU_ICON_PX))
            .color(p.text_secondary)
            .mount(ctx, row);
        ctx.window.set_pointer_transparent(item_icon, true);

        let mut ts = ctx.theme.text_style(TextRole::Body, p.text_primary);
        ts.wrap = TextWrap::NoWrap;
        let item_text =
            ctx.mount_text_styled(row, label, ts, LayoutStyle::default().flex_shrink(0.0));
        ctx.window.set_pointer_transparent(item_text, true);

        let q = Rc::clone(&actions);
        let pid = pane_id.clone();
        wire_click_handler(ctx, row, false, move || {
            q.borrow_mut().push(ChromeAction::SplitPane {
                pane_id: pid.clone(),
                orientation,
                placement,
            });
        });
    }

    let dismiss_theme = Arc::clone(&ctx.theme);
    let dismiss_spec = make_split_button_spec(lang, false);
    let dismiss_actions = Rc::clone(&actions);
    let popup_id = ctx.window.open_owned_popup(
        overlay,
        trigger.button,
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor,
            side: PopupSide::Bottom,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 6.0,
        }),
        Some(Box::new(move |pid, win: &mut Window| {
            dismiss_spec.apply_in_place(win, &dismiss_theme, trigger);
            win.set_a11y_expanded(trigger.button, Some(false));
            OverlayTransition::animate_exit_and_remove(
                win,
                overlay,
                &dismiss_theme,
                OverlayDirection::FromTop,
            );
            dismiss_actions
                .borrow_mut()
                .push(ChromeAction::PopoverDismissed { popup_id: pid });
        })),
    );
    (overlay, popup_id)
}
