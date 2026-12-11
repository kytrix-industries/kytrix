use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use market_model::{VenueId, VenueLoadState};
use smol_str::SmolStr;
use ui_core::{
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance},
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeTone},
    },
    kit::{
        context::UiContext,
        interactive::{OverlayDirection, OverlayTransition},
        surface::{GlassOverlay, Separator},
    },
    theme::{ControlSize, TextRole, Theme},
};

use crate::app::services::venue_display_name;

const POPOVER_WIDTH: f32 = 304.0;
const POPOVER_TOP_OFFSET: f32 = 38.0;
const POPOVER_Z_INDEX: i32 = 195;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VenuesPopoverAction {
    LoadVenue(VenueId),
    CancelVenue(VenueId),
    OpenVenueSettings,
    Dismiss,
}

pub struct VenuesPopover {
    overlay_root: NodeId,
    active_scrim: Option<NodeId>,
    active_card: Option<NodeId>,
    open: bool,
    actions: Rc<RefCell<Vec<VenuesPopoverAction>>>,
}

impl VenuesPopover {
    pub fn mount(_window: &mut Window, root: NodeId, _theme: &Arc<Theme>) -> Self {
        let actions: Rc<RefCell<Vec<VenuesPopoverAction>>> = Rc::new(RefCell::new(Vec::new()));
        Self {
            overlay_root: root,
            active_scrim: None,
            active_card: None,
            open: false,
            actions,
        }
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn rebuild(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        states: &[(VenueId, VenueLoadState)],
        needs_creds: &dyn Fn(VenueId) -> bool,
        tr: &Translate,
    ) {
        if !self.open {
            if let Some(scrim) = self.active_scrim.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    window,
                    scrim,
                    self.active_card.take(),
                    theme,
                    OverlayDirection::FromTop,
                );
            }
            return;
        }

        let is_entering = self.active_scrim.is_none();
        if let Some(prev) = self.active_scrim.take()
            && window.tree.is_alive(prev)
        {
            window.remove_node(prev);
        }
        self.active_card = None;

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let scrim = ctx.mount_box(
            self.overlay_root,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .padding(LogicalEdges::new(
                    px(0.0),
                    px(POPOVER_TOP_OFFSET),
                    px(0.0),
                    px(0.0),
                )),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_z_index(scrim, POPOVER_Z_INDEX);
        let q_dismiss = Rc::clone(&self.actions);
        ctx.window
            .interaction
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    q_dismiss.borrow_mut().push(VenuesPopoverAction::Dismiss);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let card = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(POPOVER_WIDTH))
                    .padding(LogicalEdges::all(px(10.0)))
                    .gap(px(0.0), px(8.0)),
            )
            .z_index(POPOVER_Z_INDEX)
            .mount(&mut ctx, scrim);
        if is_entering {
            OverlayTransition::animate_enter(&mut ctx, card, OverlayDirection::FromTop);
        }
        self.active_scrim = Some(scrim);
        self.active_card = Some(card);

        let loaded_count = VenueId::ALL
            .iter()
            .filter(|&&v| {
                states
                    .iter()
                    .find(|(id, _)| *id == v)
                    .is_some_and(|(_, s)| matches!(s, VenueLoadState::Loaded))
            })
            .count();
        let total_count = VenueId::ALL.len();
        let p = theme.palette;

        let header = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            header,
            tr.text("shell.venues.title"),
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default(),
        );
        let count_text = tr.format(
            "shell.venues.loaded_count",
            &[("loaded", &loaded_count), ("total", &total_count)],
        );
        Badge::new(count_text)
            .tone(if loaded_count > 0 {
                BadgeTone::Up
            } else {
                BadgeTone::Neutral
            })
            .mount(&mut ctx, header);

        Separator::horizontal().mount(&mut ctx, card);

        let list = ctx.mount_box(
            card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(5.0)),
            VisualStyle::default(),
        );

        for venue in VenueId::ALL {
            let state = states
                .iter()
                .find(|(v, _)| *v == venue)
                .map(|(_, s)| s)
                .unwrap_or(&VenueLoadState::Unloaded);
            let missing_creds = needs_creds(venue);
            mount_venue_row(
                &mut ctx,
                list,
                venue,
                state,
                missing_creds,
                tr,
                &self.actions,
            );
        }

        ctx.window.mark_scene_dirty();
    }

    pub fn drain_actions(&self) -> Vec<VenuesPopoverAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }
}

fn mount_venue_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    state: &VenueLoadState,
    missing_creds: bool,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<VenuesPopoverAction>>>,
) {
    let p = ctx.theme.palette;
    let radius = ctx.theme.radius.control;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(8.0), px(6.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default()
            .with_background(p.content)
            .with_border(px(1.0), p.divider)
            .with_radius(radius),
    );

    let left = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(8.0), px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    let (dot_color, glow, status_text, status_color) =
        venue_status_presentation(state, missing_creds, &ctx.theme, tr);
    let mut disc = DiscInstance::new(LogicalPoint::new(px(4.0), px(4.0)), 2.8, dot_color);
    if glow {
        disc = disc.with_glow(p.glow.beacon_width * 0.65, p.glow.beacon_alpha);
    }
    let mut dot_chart = ChartContent::default();
    dot_chart.layers.push(ChartLayer::Discs(vec![disc]));
    ctx.mount_chart(
        left,
        dot_chart,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
    );

    let text_col = ctx.mount_box(
        left,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    let name_style = ctx
        .theme
        .text_style(TextRole::Label, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        venue_display_name(venue, tr),
        name_style,
        LayoutStyle::default().width_percent(1.0),
    );
    let status_style = ctx
        .theme
        .text_style(TextRole::Micro, status_color)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        status_text,
        status_style,
        LayoutStyle::default().width_percent(1.0),
    );

    let right = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(4.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    if missing_creds && !matches!(state, VenueLoadState::Loading) {
        let q_cfg = Rc::clone(actions);
        Button::new(tr.text("shell.venues.configure_credentials"))
            .tone(ButtonTone::Secondary)
            .size(ControlSize::Xs)
            .mount_with(ctx, right, move || {
                q_cfg
                    .borrow_mut()
                    .push(VenuesPopoverAction::OpenVenueSettings);
            });
        return;
    }

    let q_act = Rc::clone(actions);
    match state {
        VenueLoadState::Unloaded => {
            Button::new(tr.text("shell.venues.load"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, right, move || {
                    q_act
                        .borrow_mut()
                        .push(VenuesPopoverAction::LoadVenue(venue));
                });
        }
        VenueLoadState::Loading => {
            Button::new(tr.text("common.cancel"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, right, move || {
                    q_act
                        .borrow_mut()
                        .push(VenuesPopoverAction::CancelVenue(venue));
                });
        }
        VenueLoadState::Loaded => {
            Button::new(tr.text("shell.venues.reload"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, right, move || {
                    q_act
                        .borrow_mut()
                        .push(VenuesPopoverAction::LoadVenue(venue));
                });
        }
        VenueLoadState::Failed(_) => {
            Button::new(tr.text("common.retry"))
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .mount_with(ctx, right, move || {
                    q_act
                        .borrow_mut()
                        .push(VenuesPopoverAction::LoadVenue(venue));
                });
        }
    }
}

fn venue_status_presentation(
    state: &VenueLoadState,
    missing_creds: bool,
    theme: &Theme,
    tr: &Translate,
) -> (Color, bool, SmolStr, Color) {
    let p = theme.palette;
    match state {
        VenueLoadState::Loaded => (
            p.market_up,
            true,
            match tr.locale() {
                Locale::En => SmolStr::new_static("Loaded"),
                Locale::ZhCn => SmolStr::new_static("已加载"),
            },
            p.market_up,
        ),
        VenueLoadState::Loading => (p.warning, true, tr.text("shell.venues.loading"), p.warning),
        VenueLoadState::Failed(_) => (p.danger, false, tr.text("shell.venues.failed"), p.danger),
        VenueLoadState::Unloaded => {
            if missing_creds {
                (
                    p.warning,
                    false,
                    tr.text("shell.venues.credentials_needed"),
                    p.warning,
                )
            } else {
                (
                    p.text_muted,
                    false,
                    match tr.locale() {
                        Locale::En => SmolStr::new_static("Unloaded"),
                        Locale::ZhCn => SmolStr::new_static("未加载"),
                    },
                    p.text_muted,
                )
            }
        }
    }
}
