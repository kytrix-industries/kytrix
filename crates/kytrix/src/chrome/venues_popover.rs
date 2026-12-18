use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use i18n::{locale::Locale, translate::Translate};
use market_model::{error::VenueLoadState, venue::VenueId};
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeTone},
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupSide},
    kit::{
        context::UiContext,
        surface::{Separator, StatusBeacon},
    },
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

use crate::app::services::venue_display_name;

const POPOVER_WIDTH: f32 = 304.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VenuesPopoverAction {
    LoadVenue(VenueId),
    CancelVenue(VenueId),
    OpenVenueSettings,
    Dismiss,
}

#[derive(Clone, PartialEq, Eq)]
struct VenuesPopoverSignature {
    theme: ThemeConfig,
    locale: Locale,
    rows: Vec<(VenueId, VenueLoadState, bool)>,
}

pub struct VenuesPopover {
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    open: Rc<Cell<bool>>,
    last_sig: Option<VenuesPopoverSignature>,
    last_shell_theme: Option<ThemeConfig>,
    actions: Rc<RefCell<Vec<VenuesPopoverAction>>>,
}

impl VenuesPopover {
    pub fn mount(_window: &mut Window, _theme: &Arc<Theme>) -> Self {
        Self {
            popover_handle: None,
            popover_gen: Rc::new(Cell::new(0)),
            open: Rc::new(Cell::new(false)),
            last_sig: None,
            last_shell_theme: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn set_open(&mut self, open: bool) {
        self.open.set(open);
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        anchor: Option<NodeId>,
        states: &[(VenueId, VenueLoadState)],
        needs_creds: &dyn Fn(VenueId) -> bool,
        tr: &Translate,
    ) {
        if !self.open.get() {
            if let Some(handle) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                handle.dismiss(window);
            }
            self.last_sig = None;
            self.last_shell_theme = None;
            return;
        }

        let shell_missing = self
            .popover_handle
            .is_none_or(|h| !window.is_alive(h.panel()));

        let card = if shell_missing {
            let Some(anchor_node) = anchor.filter(|&n| window.is_alive(n)) else {
                return;
            };
            let my_gen = self.popover_gen.get().wrapping_add(1).max(1);
            self.popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.popover_gen);
            let open_ref = Rc::clone(&self.open);
            let q_dismiss = Rc::clone(&self.actions);

            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Bottom)
                .align(PopupAlign::Center)
                .offset(4.0)
                .margin(8.0)
                .width(px(POPOVER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.md))
                .a11y_label(tr.text("shell.venues.title"))
                .open_anchored(
                    &mut ctx,
                    anchor_node,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen {
                            open_ref.set(false);
                            q_dismiss.borrow_mut().push(VenuesPopoverAction::Dismiss);
                        }
                    })),
                );
            self.popover_handle = Some(handle);
            self.last_shell_theme = Some(theme.config);
            self.last_sig = None;
            handle.panel()
        } else {
            let handle = self.popover_handle.expect("alive popover");
            if let Some(anchor_node) = anchor.filter(|&n| window.is_alive(n)) {
                let anchor_rect = window.node_screen_rect(anchor_node);
                window.set_overlay_placement(
                    handle.id(),
                    Some(anchor_node),
                    Some(ui::interaction::PopupPlacement {
                        anchor: anchor_rect,
                        side: PopupSide::Bottom,
                        align: PopupAlign::Center,
                        offset: 4.0,
                        margin: 8.0,
                    }),
                );
            }
            if self.last_shell_theme != Some(theme.config) {
                self.last_shell_theme = Some(theme.config);
                window.mark_scene_dirty();
            }
            handle.panel()
        };

        let rows: Vec<(VenueId, VenueLoadState, bool)> = VenueId::ALL
            .iter()
            .map(|&venue| {
                let state = states
                    .iter()
                    .find(|(v, _)| *v == venue)
                    .map(|(_, s)| s.clone())
                    .unwrap_or(VenueLoadState::Unloaded);
                (venue, state, needs_creds(venue))
            })
            .collect();

        let sig = VenuesPopoverSignature {
            theme: theme.config,
            locale: tr.locale(),
            rows,
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        ctx.clear_children(card);

        let loaded_count = sig
            .rows
            .iter()
            .filter(|(_, s, _)| matches!(s, VenueLoadState::Loaded))
            .count();
        let total_count = VenueId::ALL.len();
        let p = theme.palette;
        let sp = theme.spacing;

        let header = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            header,
            tr.text("shell.venues.title"),
            TextRole::SectionTitle,
            p.text_primary,
            LayoutStyle::default(),
        );
        let count_text = tr.format(
            "shell.venues.loaded_count",
            &[("loaded", &loaded_count), ("total", &total_count)],
        );
        Badge::new(count_text)
            .tone(if loaded_count > 0 {
                BadgeTone::Success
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
                .gap(px(0.0), sp.xs),
            VisualStyle::default(),
        );

        for (venue, state, missing_creds) in &sig.rows {
            mount_venue_row(
                &mut ctx,
                list,
                *venue,
                state,
                *missing_creds,
                tr,
                &self.actions,
            );
        }

        self.last_sig = Some(sig);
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
    let sp = ctx.theme.spacing;
    let row = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xs))
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
    );

    let left = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.sm, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    let (dot_color, glow, status_text, status_color) =
        venue_status_presentation(state, missing_creds, &ctx.theme, tr);
    StatusBeacon::new(dot_color)
        .diameter(px(8.0))
        .radius(2.8)
        .glow_scale(if glow { 0.65 } else { 0.0 })
        .mount(ctx, left);

    let text_col = ctx.mount_box(
        left,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );
    let name_style = ctx
        .theme
        .text_style(TextRole::ControlLabel, p.text_primary)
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
        .text_style(TextRole::Meta, status_color)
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
            .gap(sp.xs, px(0.0))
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
            p.success,
            true,
            match tr.locale() {
                Locale::En => SmolStr::new_static("Loaded"),
                Locale::ZhCn => SmolStr::new_static("已加载"),
            },
            p.success,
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
