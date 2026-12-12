use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{ChartContent, ChartLayer, DiscInstance},
    controls::button::{Button, ButtonTone, IconButton},
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::{EmptyState, GlassOverlay, GlassPanel},
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextStyle,
    theme::{ControlSize, SurfaceRole, TextRole, blend_over},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    contract::TabHeaderItem,
    follow::{follow_group_colors, follow_group_label},
    identity::{FollowGroup, PaneId, TabId},
    persistence::SplitOrientation,
    services::LanguageState,
    status::clear_children,
};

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
    RequestAddTab {
        pane_id: PaneId,
    },
    RequestReplaceTab {
        pane_id: PaneId,
        tab_id: TabId,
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
    SplitPane {
        pane_id: PaneId,
        orientation: SplitOrientation,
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
    },
}

pub type ChromeActionQueue = Rc<RefCell<Vec<ChromeAction>>>;

pub struct PaneChrome {
    pub pane_id: PaneId,
    pub container: NodeId,
    pub header_row: NodeId,
    pub left_slot: NodeId,
    pub toolbar_slot: NodeId,
    pub chrome_slot: NodeId,
    pub follow_slot: NodeId,
    pub maximize_slot: NodeId,
    pub split_right_button: NodeId,
    pub split_down_button: NodeId,
    pub close_button: NodeId,
    pub divider: NodeId,
    pub body_slot: NodeId,
    actions: ChromeActionQueue,
    can_close: bool,
    maximized: bool,
    supports_follow: bool,
    follow_group: Option<FollowGroup>,
}

impl PaneChrome {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        pane_id: PaneId,
        actions: ChromeActionQueue,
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
        let header_row = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(header_h)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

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

        let follow_slot = ctx.mount_box(
            chrome_slot,
            LayoutStyle::default().row().flex_shrink(0.0).align_center(),
            VisualStyle::default(),
        );

        let q_gal = Rc::clone(&actions);
        let pid_gal = pane_id.clone();
        IconButton::new(IconName::Grid, "Select widget")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chrome_slot, move || {
                q_gal.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid_gal.clone(),
                });
            });

        let maximize_slot = ctx.mount_box(
            chrome_slot,
            LayoutStyle::default().row().flex_shrink(0.0).align_center(),
            VisualStyle::default(),
        );

        let q_sr = Rc::clone(&actions);
        let pid_sr = pane_id.clone();
        let split_right_button = IconButton::new(IconName::ChevronRight, "Split right")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chrome_slot, move || {
                q_sr.borrow_mut().push(ChromeAction::SplitPane {
                    pane_id: pid_sr.clone(),
                    orientation: SplitOrientation::Horizontal,
                });
            });

        let q_sd = Rc::clone(&actions);
        let pid_sd = pane_id.clone();
        let split_down_button = IconButton::new(IconName::ChevronDown, "Split down")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chrome_slot, move || {
                q_sd.borrow_mut().push(ChromeAction::SplitPane {
                    pane_id: pid_sd.clone(),
                    orientation: SplitOrientation::Vertical,
                });
            });

        let q_close = Rc::clone(&actions);
        let pid_close = pane_id.clone();
        let close_button = IconButton::new(IconName::Close, "Close pane")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chrome_slot, move || {
                q_close.borrow_mut().push(ChromeAction::ClosePane {
                    pane_id: pid_close.clone(),
                });
            });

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

        let mut chrome = Self {
            pane_id,
            container,
            header_row,
            left_slot,
            toolbar_slot,
            chrome_slot,
            follow_slot,
            maximize_slot,
            split_right_button,
            split_down_button,
            close_button,
            divider,
            body_slot,
            actions,
            can_close: !can_close,
            maximized: true,
            supports_follow,
            follow_group,
        };
        chrome.set_can_close(ctx, can_close);
        chrome.set_maximized(ctx, false);
        chrome.render_follow_badge(ctx);
        chrome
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

    pub fn refresh_theme(&mut self, ctx: &mut UiContext<'_>) {
        ctx.set_visual_style(
            self.container,
            ctx.theme.surface_visual(SurfaceRole::GlassPanel),
        );
        ctx.set_visual_style(
            self.divider,
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        clear_children(ctx, self.chrome_slot);
        self.follow_slot = ctx.mount_box(
            self.chrome_slot,
            LayoutStyle::default().row().flex_shrink(0.0).align_center(),
            VisualStyle::default(),
        );

        let q_gal = Rc::clone(&self.actions);
        let pid_gal = self.pane_id.clone();
        IconButton::new(IconName::Grid, "Select widget")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, self.chrome_slot, move || {
                q_gal.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid_gal.clone(),
                });
            });

        self.maximize_slot = ctx.mount_box(
            self.chrome_slot,
            LayoutStyle::default().row().flex_shrink(0.0).align_center(),
            VisualStyle::default(),
        );

        let q_sr = Rc::clone(&self.actions);
        let pid_sr = self.pane_id.clone();
        self.split_right_button = IconButton::new(IconName::ChevronRight, "Split right")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, self.chrome_slot, move || {
                q_sr.borrow_mut().push(ChromeAction::SplitPane {
                    pane_id: pid_sr.clone(),
                    orientation: SplitOrientation::Horizontal,
                });
            });

        let q_sd = Rc::clone(&self.actions);
        let pid_sd = self.pane_id.clone();
        self.split_down_button = IconButton::new(IconName::ChevronDown, "Split down")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, self.chrome_slot, move || {
                q_sd.borrow_mut().push(ChromeAction::SplitPane {
                    pane_id: pid_sd.clone(),
                    orientation: SplitOrientation::Vertical,
                });
            });

        let q_close = Rc::clone(&self.actions);
        let pid_close = self.pane_id.clone();
        self.close_button = IconButton::new(IconName::Close, "Close pane")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, self.chrome_slot, move || {
                q_close.borrow_mut().push(ChromeAction::ClosePane {
                    pane_id: pid_close.clone(),
                });
            });

        let prev_close = self.can_close;
        self.can_close = !prev_close;
        self.set_can_close(ctx, prev_close);

        let prev_max = self.maximized;
        self.maximized = !prev_max;
        self.set_maximized(ctx, prev_max);

        self.render_follow_badge(ctx);
    }

    pub fn set_can_close(&mut self, ctx: &mut UiContext<'_>, can_close: bool) {
        if self.can_close == can_close {
            return;
        }
        self.can_close = can_close;
        self.sync_action_buttons(ctx);
    }

    pub fn set_maximized(&mut self, ctx: &mut UiContext<'_>, maximized: bool) {
        if self.maximized == maximized {
            return;
        }
        self.maximized = maximized;
        clear_children(ctx, self.maximize_slot);
        let icon = if maximized {
            IconName::Minimize
        } else {
            IconName::Maximize
        };
        let label = if maximized {
            "Restore pane"
        } else {
            "Maximize pane"
        };
        let q = Rc::clone(&self.actions);
        let pid = self.pane_id.clone();
        IconButton::new(icon, label)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .active(maximized)
            .mount_with(ctx, self.maximize_slot, move || {
                q.borrow_mut().push(ChromeAction::ToggleMaximize {
                    pane_id: pid.clone(),
                });
            });
        self.sync_action_buttons(ctx);
    }

    fn sync_action_buttons(&self, ctx: &mut UiContext<'_>) {
        let size = ctx.theme.density.control_height(ControlSize::Xs);
        let visible_layout = LayoutStyle::default()
            .size(size, size)
            .align_center()
            .justify_center()
            .flex_shrink(0.0);
        let hidden_layout = LayoutStyle::default().display_none();
        let show_split = !self.maximized;
        let show_close = !self.maximized && self.can_close;
        ctx.set_layout_style(
            self.split_right_button,
            if show_split {
                visible_layout.clone()
            } else {
                hidden_layout.clone()
            },
        );
        ctx.set_layout_style(
            self.split_down_button,
            if show_split {
                visible_layout.clone()
            } else {
                hidden_layout.clone()
            },
        );
        ctx.set_layout_style(
            self.close_button,
            if show_close {
                visible_layout
            } else {
                hidden_layout
            },
        );
        ctx.window.mark_scene_dirty();
    }

    pub fn set_follow_state(
        &mut self,
        ctx: &mut UiContext<'_>,
        supports_follow: bool,
        follow_group: Option<FollowGroup>,
    ) {
        self.supports_follow = supports_follow;
        self.follow_group = follow_group;
        self.render_follow_badge(ctx);
    }

    pub fn render_follow_badge(&self, ctx: &mut UiContext<'_>) {
        clear_children(ctx, self.follow_slot);
        if !self.supports_follow {
            return;
        }
        let h = ctx.theme.density.control_xs;
        let (visual, label, fg, dot_color) = match self.follow_group {
            Some(group) => {
                let colors = follow_group_colors(group);
                (
                    VisualStyle::default()
                        .with_background(colors.background)
                        .with_border(px(1.0), colors.border)
                        .with_radius(ctx.theme.radius.control),
                    follow_group_label(group),
                    colors.foreground,
                    Some(colors.dot),
                )
            }
            None => (
                VisualStyle::default()
                    .with_background(ctx.theme.palette.hover_veil)
                    .with_border(px(1.0), ctx.theme.palette.divider)
                    .with_radius(ctx.theme.radius.control),
                SmolStr::new_static("—"),
                ctx.theme.palette.text_muted,
                None,
            ),
        };
        let pill = ctx.mount_box(
            self.follow_slot,
            LayoutStyle::default()
                .row()
                .height(h)
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .justify_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            visual,
        );
        let a11y_label = match self.follow_group {
            Some(g) => format_smolstr!("Follow Group {}", g.number()),
            None => SmolStr::new_static("Follow Group None"),
        };
        ctx.set_a11y(pill, accesskit::Role::Button, a11y_label, None);
        ctx.set_focusable(pill, FocusPolicy::TabStop);
        ctx.set_cursor(pill, Cursor::Pointer);

        if let Some(dot) = dot_color {
            let mut chart = ChartContent::default();
            chart.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(LogicalPoint::new(px(3.5), px(3.5)), 2.5, dot).with_glow(
                    ctx.theme.palette.glow.beacon_width * 0.55,
                    ctx.theme.palette.glow.beacon_alpha,
                ),
            ]));
            ctx.mount_chart(
                pill,
                chart,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
            );
        }
        let mut ts = TextStyle::default()
            .with_size(px(11.0))
            .with_weight(600)
            .with_color(fg);
        ts.tabular_nums = true;
        ts.font_family = SmolStr::new_static("monospace");
        ctx.mount_text_styled(pill, label, ts, LayoutStyle::default());

        let q = Rc::clone(&self.actions);
        let pid = self.pane_id.clone();
        wire_click_handler(ctx, pill, false, move || {
            q.borrow_mut().push(ChromeAction::ToggleFollowPicker {
                pane_id: pid.clone(),
            });
        });
    }

    pub fn render_title_header(&self, ctx: &mut UiContext<'_>, icon: IconName, title: SmolStr) {
        clear_children(ctx, self.left_slot);
        let drag_handle = ctx.mount_box(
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
        ctx.set_cursor(drag_handle, Cursor::Grab);
        Icon::new(icon)
            .size(px(13.0))
            .color(ctx.theme.palette.text_secondary)
            .mount(ctx, drag_handle);
        ctx.mount_text(
            drag_handle,
            title,
            TextRole::PanelTitle,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        self.wire_pane_drag_handle(ctx, drag_handle);
    }

    pub fn render_tab_strip(&self, ctx: &mut UiContext<'_>, tabs: &[TabHeaderItem]) {
        clear_children(ctx, self.left_slot);
        let tab_h = px(22.0);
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
                    .flex_shrink(0.0)
                    .justify_between(),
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
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );

            if !tab.pinned {
                let mut dot_chart = ChartContent::default();
                dot_chart
                    .layers
                    .push(ChartLayer::Discs(vec![DiscInstance::new(
                        LogicalPoint::new(px(2.5), px(2.5)),
                        2.0,
                        ctx.theme.palette.accent,
                    )]));
                ctx.mount_chart(
                    row,
                    dot_chart,
                    LayoutStyle::default()
                        .size(px(5.0), px(5.0))
                        .flex_shrink(0.0),
                );
            }

            let mut ts = ctx.theme.text_style(TextRole::Label, fg);
            ts.font_size = px(11.0);
            ts.tabular_nums = true;
            ctx.mount_text_styled(row, tab.label.clone(), ts, LayoutStyle::default());

            let q_close = Rc::clone(&self.actions);
            let pid_close = self.pane_id.clone();
            let tid_close = tab.id.clone();
            let close_x = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .size(px(14.0), px(14.0))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default().with_radius(ctx.theme.radius.micro),
            );
            ctx.set_cursor(close_x, Cursor::Pointer);
            Icon::new(IconName::Close)
                .size(px(9.0))
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, close_x);
            wire_click_handler(ctx, close_x, false, move || {
                q_close.borrow_mut().push(ChromeAction::CloseTab {
                    pane_id: pid_close.clone(),
                    tab_id: tid_close.clone(),
                });
            });

            if tab.active {
                ctx.mount_box(
                    pill,
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.5))
                        .flex_shrink(0.0),
                    VisualStyle::default().with_background(ctx.theme.palette.accent),
                );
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
                ctx.window.on_event(pill, EventPhase::Target, move |ev, _| {
                    if let RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } = ev.event
                    {
                        q_drag.borrow_mut().push(ChromeAction::BeginTabDrag {
                            pane_id: pid_drag.clone(),
                            tab_id: tid_drag.clone(),
                            start_pos: position,
                        });
                    }
                    Propagation::Continue
                });
            }
        }

        let q_add = Rc::clone(&self.actions);
        let pid_add = self.pane_id.clone();
        IconButton::new(IconName::Plus, "Add instrument tab")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, self.left_slot, move || {
                q_add.borrow_mut().push(ChromeAction::RequestAddTab {
                    pane_id: pid_add.clone(),
                });
            });

        let drag_spacer = ctx.mount_box(
            self.left_slot,
            LayoutStyle::default()
                .flex_grow(1.0)
                .min_width(px(16.0))
                .height_percent(1.0),
            VisualStyle::default(),
        );
        ctx.set_cursor(drag_spacer, Cursor::Grab);
        self.wire_pane_drag_handle(ctx, drag_spacer);
    }

    pub fn render_empty_body(&self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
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

    fn wire_pane_drag_handle(&self, ctx: &mut UiContext<'_>, node: NodeId) {
        let q = Rc::clone(&self.actions);
        let pid = self.pane_id.clone();
        let handler = Rc::new(RefCell::new(
            move |ev: &ui::interaction::DispatchedEvent| {
                if let RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    q.borrow_mut().push(ChromeAction::BeginPaneDrag {
                        pane_id: pid.clone(),
                        start_pos: position,
                    });
                }
                Propagation::Continue
            },
        ));
        let h1 = Rc::clone(&handler);
        ctx.window
            .on_event(node, EventPhase::Target, move |ev, _| (h1.borrow_mut())(ev));
        let h2 = handler;
        ctx.window
            .on_event(node, EventPhase::Bubble, move |ev, _| (h2.borrow_mut())(ev));
    }
}

pub fn mount_follow_picker_popover(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    anchor_pos: LogicalPoint,
    pane_id: PaneId,
    current: Option<FollowGroup>,
    actions: ChromeActionQueue,
) -> NodeId {
    let overlay = GlassOverlay::new()
        .z_index(800)
        .layout(
            LayoutStyle::default()
                .absolute()
                .inset_xy(anchor_pos.x, anchor_pos.y)
                .column()
                .width(px(148.0))
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(6.0), px(6.0)),
        )
        .mount(ctx, parent);

    let header = ctx.mount_box(
        overlay,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .justify_between()
            .align_center(),
        VisualStyle::default(),
    );
    ctx.mount_text(
        header,
        SmolStr::new_static("Follow Group"),
        TextRole::Micro,
        ctx.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let q_none = Rc::clone(&actions);
    let pid_none = pane_id.clone();
    Button::new("None")
        .tone(if current.is_none() {
            ButtonTone::Primary
        } else {
            ButtonTone::Secondary
        })
        .size(ControlSize::Xs)
        .full_width(true)
        .mount_with(ctx, overlay, move || {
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
                .gap(px(4.0), px(4.0)),
            VisualStyle::default(),
        );
        for &group in chunk {
            let colors = follow_group_colors(group);
            let active = current == Some(group);
            let vis = VisualStyle::default()
                .with_background(if active {
                    colors.dot.with_opacity(0.22)
                } else {
                    colors.background
                })
                .with_border(
                    px(if active { 1.5 } else { 1.0 }),
                    if active { colors.dot } else { colors.border },
                )
                .with_radius(ctx.theme.radius.control);
            let tile = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .height(px(26.0))
                    .align_center()
                    .justify_center()
                    .gap(px(4.0), px(0.0)),
                vis,
            );
            ctx.set_cursor(tile, Cursor::Pointer);
            ctx.set_focusable(tile, FocusPolicy::TabStop);
            ctx.set_a11y(
                tile,
                accesskit::Role::Button,
                format_smolstr!("Follow Group {}", group.number()),
                None,
            );

            let mut dot_chart = ChartContent::default();
            dot_chart
                .layers
                .push(ChartLayer::Discs(vec![DiscInstance::new(
                    LogicalPoint::new(px(3.5), px(3.5)),
                    2.5,
                    colors.dot,
                )]));
            ctx.mount_chart(
                tile,
                dot_chart,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
            );
            let mut ts = TextStyle::default()
                .with_size(px(11.5))
                .with_weight(600)
                .with_color(colors.foreground);
            ts.tabular_nums = true;
            ts.font_family = SmolStr::new_static("monospace");
            ctx.mount_text_styled(tile, follow_group_label(group), ts, LayoutStyle::default());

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

    overlay
}
