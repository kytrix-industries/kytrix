use std::{cell::RefCell, rc::Rc};

use ahash::AHashSet;
use i18n::t;
use kytrix_model::domains::WalletTransfer;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    color::Color,
    controls::{
        button::{ButtonTone, IconButton},
        feedback::{Badge, BadgeTone},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::model::{TransferDirection, format_transfer_time, solscan_account_url, solscan_tx_url};

pub const TRANSFER_ROW_HEIGHT: f32 = 88.0;
const ADDRESS_LABEL_WIDTH: f32 = 36.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    OpenManageDialog,
    CloseManageDialog,
    SetAddressInput(SmolStr),
    SubmitAddAddress,
    DeleteAddress(SmolStr),
    RefreshSelections,
    ScrollBody(f32),
    SetScrollY(f32),
    ScrollDialogList(f32),
    SetDialogScrollY(f32),
    OpenUrl(SmolStr),
    CopyAddress(SmolStr),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    invalidate_ancestors_layout(ctx, parent);
}

pub fn clear_subtree_layout_cache(ctx: &mut UiContext<'_>, root: NodeId) {
    invalidate_ancestors_layout(ctx, root);
}

pub fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, _start: NodeId) {
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    manage_disabled: bool,
    monitored_quota: Option<(usize, usize)>,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, toolbar_slot);

    let manage_actions = Rc::clone(actions);
    let manage_wake = dispatcher.clone();
    let manage_wrap = ctx.mount_box(
        toolbar_slot,
        LayoutStyle::default().row().flex_shrink(0.0),
        VisualStyle::default(),
    );
    IconButton::new(IconName::Sliders, lang.text("widget.solana_wallet.manage"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .disabled(manage_disabled)
        .mount_with(ctx, manage_wrap, move || {
            manage_actions.borrow_mut().push(UiAction::OpenManageDialog);
            manage_wake.wake();
        });

    if let Some((count, limit)) = monitored_quota {
        let tone = if count >= limit {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        let label = format_smolstr!("{count}/{limit}");
        let badge = Badge::new(label.clone())
            .tone(tone)
            .mount(ctx, toolbar_slot)
            .root();
        ctx.set_a11y(
            badge,
            accesskit::Role::Status,
            SmolStr::new_static("Monitored addresses"),
            Some(label),
        );
    }

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub struct BodyRenderState<'a> {
    pub transfers: &'a [WalletTransfer],
    pub monitored: &'a AHashSet<SmolStr>,
    pub time_zone: UtcOffset,
    pub scroll_y: &'a mut f32,
    pub pending_flashes: &'a AHashSet<SmolStr>,
    pub list_handle: &'a mut Option<VirtualListHandle>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_body(ctx: &mut UiContext<'_>, body_slot: NodeId, state: &mut BodyRenderState<'_>) {
    if state.transfers.is_empty() {
        *state.list_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Region,
            state.lang.text("widget.names.solana_wallet"),
            None,
        );
        EmptyState::new(state.lang.text("common.no_data"))
            .icon(Some(IconName::Wallet))
            .mount(ctx, root);
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    let viewport_h = ctx
        .window
        .node_geometry(body_slot)
        .map(|g| g.world_rect.size.height.value())
        .filter(|&h| h > 40.0)
        .unwrap_or(480.0);

    let mut model = VirtualListModel::uniform(
        state.transfers.len(),
        px(TRANSFER_ROW_HEIGHT),
        px(viewport_h.max(TRANSFER_ROW_HEIGHT)),
    );
    model.scroll_by(*state.scroll_y);
    *state.scroll_y = model.scroll_y.value();

    let env = TransferRenderEnv {
        monitored: state.monitored,
        time_zone: state.time_zone,
        pending_flashes: state.pending_flashes,
        actions: state.actions,
        dispatcher: state.dispatcher,
        lang: state.lang,
    };
    let transfers = state.transfers;

    let visible_range = model.visible_range();
    let max_on_screen = (model.viewport_height.value() / TRANSFER_ROW_HEIGHT).ceil() as usize;
    let flash_end = visible_range
        .start
        .saturating_add(max_on_screen)
        .min(visible_range.end);

    if let Some(handle) = state
        .list_handle
        .as_ref()
        .filter(|h| ctx.window.is_alive(h.root()))
    {
        handle.sync_theme(ctx.window, &ctx.theme);
        handle.sync_rows(ctx, &model, |ctx, slot, idx| {
            let Some(transfer) = transfers.get(idx) else {
                return;
            };
            let row_visible = idx >= visible_range.start && idx < flash_end;
            mount_transfer_row(ctx, slot, transfer, row_visible, &env);
        });
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    clear_children_and_layout_cache(ctx, body_slot);

    let root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_a11y(
        root,
        accesskit::Role::Region,
        state.lang.text("widget.names.solana_wallet"),
        None,
    );

    let on_scroll: Option<ScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            actions.borrow_mut().push(UiAction::ScrollBody(delta_y));
            dispatcher.wake();
        })))
    };
    let on_scroll_to: Option<ScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |next_y: f32| {
            actions.borrow_mut().push(UiAction::SetScrollY(next_y));
            dispatcher.wake();
        })))
    };

    let handle = VirtualList::new(state.lang.text("widget.solana_wallet.scroll_transfers"))
        .separators(false)
        .mount(ctx, root, on_scroll, on_scroll_to);
    handle.sync_rows(ctx, &model, |ctx, slot, idx| {
        let Some(transfer) = transfers.get(idx) else {
            return;
        };
        let row_visible = idx >= visible_range.start && idx < flash_end;
        mount_transfer_row(ctx, slot, transfer, row_visible, &env);
    });
    *state.list_handle = Some(handle);

    clear_subtree_layout_cache(ctx, body_slot);
}

struct TransferRenderEnv<'a> {
    monitored: &'a AHashSet<SmolStr>,
    time_zone: UtcOffset,
    pending_flashes: &'a AHashSet<SmolStr>,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

fn mount_transfer_row(
    ctx: &mut UiContext<'_>,
    slot: NodeId,
    transfer: &WalletTransfer,
    row_visible: bool,
    env: &TransferRenderEnv<'_>,
) {
    let palette = ctx.theme.palette;
    let direction = TransferDirection::resolve(
        transfer.from_address.as_deref(),
        transfer.to_address.as_deref(),
        env.monitored,
    );
    let amount_text = format_smolstr!("{} {}", transfer.amount, transfer.token_symbol);
    let time_text = format_transfer_time(transfer.timestamp_ms.as_i64(), env.time_zone);

    let row = ctx.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(TRANSFER_ROW_HEIGHT))
            .overflow_hidden(),
        ctx.theme.surface_visual(SurfaceRole::FlatRow),
    );
    let row_a11y = t!(
        env.lang.translate(),
        "widget.solana_wallet.transfer",
        amount = amount_text,
        time = time_text
    );
    ctx.set_a11y(row, accesskit::Role::Group, row_a11y, None);

    let content = ctx.mount_box(
        row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::xy(px(10.0), px(6.0)))
            .gap(px(0.0), px(4.0))
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );

    if row_visible
        && env.pending_flashes.contains(&transfer.event_id)
        && !ctx.theme.config.reduce_motion
    {
        ctx.trigger_tick_flash(content, direction != TransferDirection::Outgoing);
    }

    let top_row = ctx.mount_box(
        content,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(22.0))
            .min_width(px(0.0))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let left_group = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let dir_tone = match direction {
        TransferDirection::Incoming => BadgeTone::Up,
        TransferDirection::Outgoing => BadgeTone::Down,
        TransferDirection::SelfTransfer => BadgeTone::Info,
        TransferDirection::Observed => BadgeTone::Neutral,
    };
    Badge::new(SmolStr::new_static(direction.badge_label()))
        .tone(dir_tone)
        .mount(ctx, left_group);

    Badge::new(transfer.token_symbol.clone())
        .tone(BadgeTone::Accent)
        .mount(ctx, left_group);

    let amount_color = match direction {
        TransferDirection::Incoming => palette.market_up,
        TransferDirection::Outgoing => palette.market_down,
        TransferDirection::SelfTransfer | TransferDirection::Observed => palette.text_primary,
    };
    mount_mono_text(
        ctx,
        left_group,
        amount_text,
        MonoTextSpec {
            role: TextRole::Numeric,
            weight: 600,
            color: amount_color,
            align: TextAlign::Start,
            grow: true,
        },
    );

    let right_group = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );
    mount_mono_text(
        ctx,
        right_group,
        time_text,
        MonoTextSpec {
            role: TextRole::NumericCompact,
            weight: 400,
            color: palette.text_muted,
            align: TextAlign::End,
            grow: false,
        },
    );

    if !transfer.tx_hash.is_empty() {
        let tx_url = solscan_tx_url(transfer.tx_hash.as_str());
        let tx_actions = Rc::clone(env.actions);
        let tx_wake = env.dispatcher.clone();
        let tx_wrap = ctx.mount_box(
            right_group,
            LayoutStyle::default().row().flex_shrink(0.0),
            VisualStyle::default(),
        );
        IconButton::new(
            IconName::ExternalLink,
            format_smolstr!("Solscan TX: {}", transfer.tx_hash),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, tx_wrap, move || {
            tx_actions
                .borrow_mut()
                .push(UiAction::OpenUrl(tx_url.clone()));
            tx_wake.wake();
        });
    }

    let from_label = env.lang.text("widget.solana_wallet.from");
    mount_address_line(
        ctx,
        content,
        AddressLineSpec {
            label: from_label,
            address: transfer.from_address.as_ref(),
            is_monitored: transfer
                .from_address
                .as_ref()
                .is_some_and(|addr| env.monitored.contains(addr.as_str())),
            side_tag: "From",
        },
        env,
    );

    let to_label = env.lang.text("widget.solana_wallet.to");
    mount_address_line(
        ctx,
        content,
        AddressLineSpec {
            label: to_label,
            address: transfer.to_address.as_ref(),
            is_monitored: transfer
                .to_address
                .as_ref()
                .is_some_and(|addr| env.monitored.contains(addr.as_str())),
            side_tag: "To",
        },
        env,
    );

    ctx.mount_box(
        row,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(palette.divider),
    );
}

struct AddressLineSpec<'a> {
    label: SmolStr,
    address: Option<&'a SmolStr>,
    is_monitored: bool,
    side_tag: &'static str,
}

fn mount_address_line(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: AddressLineSpec<'_>,
    env: &TransferRenderEnv<'_>,
) {
    let palette = ctx.theme.palette;
    let line = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(22.0))
            .min_width(px(0.0))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut label_style = ctx.theme.text_style(TextRole::Meta, palette.text_muted);
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        line,
        spec.label,
        label_style,
        LayoutStyle::default()
            .width(px(ADDRESS_LABEL_WIDTH))
            .flex_shrink(0.0),
    );

    let addr_text = spec
        .address
        .cloned()
        .unwrap_or_else(|| SmolStr::new_static("--"));
    mount_mono_text(
        ctx,
        line,
        addr_text,
        MonoTextSpec {
            role: TextRole::Code,
            weight: if spec.is_monitored { 600 } else { 400 },
            color: if spec.is_monitored {
                palette.text_primary
            } else {
                palette.text_secondary
            },
            align: TextAlign::Start,
            grow: true,
        },
    );

    if let Some(address) = spec.address {
        let buttons = ctx.mount_box(
            line,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(px(2.0), px(0.0)),
            VisualStyle::default(),
        );

        let copy_prefix = env.lang.text("window.account.copy_wallet_address");
        let copy_addr = address.clone();
        let copy_actions = Rc::clone(env.actions);
        let copy_wake = env.dispatcher.clone();
        IconButton::new(
            IconName::Copy,
            format_smolstr!("{copy_prefix} ({}): {}", spec.side_tag, address),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, buttons, move || {
            copy_actions
                .borrow_mut()
                .push(UiAction::CopyAddress(copy_addr.clone()));
            copy_wake.wake();
        });

        let explorer_url = solscan_account_url(address.as_str());
        let link_actions = Rc::clone(env.actions);
        let link_wake = env.dispatcher.clone();
        IconButton::new(
            IconName::Link,
            format_smolstr!("Solscan Account ({}): {}", spec.side_tag, address),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, buttons, move || {
            link_actions
                .borrow_mut()
                .push(UiAction::OpenUrl(explorer_url.clone()));
            link_wake.wake();
        });
    }
}

pub struct MonoTextSpec {
    pub role: TextRole,
    pub weight: u16,
    pub color: Color,
    pub align: TextAlign,
    pub grow: bool,
}

pub fn mount_mono_text(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    spec: MonoTextSpec,
) -> NodeId {
    let mut style = ctx.theme.text_style(spec.role, spec.color);
    style.font_weight = spec.weight;
    style.align = spec.align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    let layout = if spec.grow {
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0)
    } else {
        LayoutStyle::default().flex_shrink(0.0)
    };
    ctx.mount_text_styled(parent, text, style, layout)
}
