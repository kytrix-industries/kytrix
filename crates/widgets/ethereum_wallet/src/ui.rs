use std::{cell::RefCell, rc::Rc};

use ahash::AHashSet;
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    color::Color,
    controls::{
        button::{ButtonTone, IconButton},
        feedback::{Badge, BadgeTone},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::ContentBox,
    },
    math::{LogicalEdges, LogicalPx, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::model::{TransferDirection, TransferFeed, TransferItem};

pub const TRANSFER_ROW_HEIGHT_PX: f32 = 82.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    OpenManageDialog,
    CloseManageDialog,
    RefreshSelections,
    SetDraftAddress(SmolStr),
    SubmitAddAddress,
    DeleteAddress(SmolStr),
    ScrollFeed(f32),
    SetScrollY(f32),
    ScrollDialogAddresses(f32),
    SetDialogScrollY(f32),
    CopyText(SmolStr),
    OpenUrl(SmolStr),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    invalidate_ancestors_layout(ctx, parent);
}

pub fn clear_subtree_layout_cache(ctx: &mut UiContext<'_>, root: NodeId) {
    invalidate_ancestors_layout(ctx, root);
}

fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, _start: NodeId) {
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

pub struct ToolbarRenderState<'a> {
    pub toolbar_slot: NodeId,
    pub signed_in: bool,
    pub monitored_count: Option<usize>,
    pub effective_limit: Option<usize>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_toolbar(ctx: &mut UiContext<'_>, state: ToolbarRenderState<'_>) {
    let ToolbarRenderState {
        toolbar_slot,
        signed_in,
        monitored_count,
        effective_limit,
        actions,
        dispatcher,
        lang,
    } = state;
    clear_children_and_layout_cache(ctx, toolbar_slot);

    if signed_in && let (Some(count), Some(limit)) = (monitored_count, effective_limit) {
        let label = format_smolstr!("{count}/{limit}");
        let pill = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .row()
                    .height(ControlSize::Xs.height())
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .flex_shrink(0.0),
            )
            .mount(ctx, toolbar_slot);
        let quota_a11y = t!(
            lang.translate(),
            "widget.ethereum_wallet.monitored_addresses",
            current = count,
            limit = limit
        );
        ctx.set_a11y(
            pill,
            accesskit::Role::Status,
            quota_a11y,
            Some(label.clone()),
        );
        Icon::new(IconName::Wallet)
            .icon_size(IconSize::Xs)
            .color(if count >= limit && limit > 0 {
                ctx.theme.palette.warning
            } else {
                ctx.theme.palette.text_muted
            })
            .mount(ctx, pill);
        let mut style = ctx
            .theme
            .text_style(TextRole::NumericCompact, ctx.theme.palette.text_secondary);
        style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(pill, label, style, LayoutStyle::default().flex_shrink(0.0));
    }

    let manage_queue = Rc::clone(actions);
    let manage_wake = dispatcher.clone();
    IconButton::new(
        IconName::Sliders,
        lang.text("widget.ethereum_wallet.manage"),
    )
    .tone(ButtonTone::Default)
    .size(ControlSize::Xs)
    .disabled(!signed_in)
    .mount_with(ctx, toolbar_slot, move || {
        manage_queue.borrow_mut().push(UiAction::OpenManageDialog);
        manage_wake.wake();
    });

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub struct FeedRenderState<'a> {
    pub body_slot: NodeId,
    pub feed: &'a TransferFeed,
    pub monitored: &'a AHashSet<SmolStr>,
    pub scroll_y: &'a mut f32,
    pub viewport_height: LogicalPx,
    pub time_zone: UtcOffset,
    pub flash_event_id: Option<&'a str>,
    pub list_handle: &'a mut Option<VirtualListHandle>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_feed(ctx: &mut UiContext<'_>, state: FeedRenderState<'_>) {
    let FeedRenderState {
        body_slot,
        feed,
        monitored,
        scroll_y,
        viewport_height,
        time_zone,
        flash_event_id,
        list_handle,
        actions,
        dispatcher,
        lang,
    } = state;

    let mut model = VirtualListModel::uniform(
        feed.len(),
        px(TRANSFER_ROW_HEIGHT_PX),
        viewport_height.max(px(TRANSFER_ROW_HEIGHT_PX)),
    );
    if feed.is_empty() {
        *scroll_y = 0.0;
    } else {
        model.scroll_by(*scroll_y);
        *scroll_y = model.scroll_y.value();
    }

    let row_env = TransferRowEnv {
        monitored,
        time_zone,
        from_label: lang.text("widget.ethereum_wallet.from"),
        to_label: lang.text("widget.ethereum_wallet.to"),
        copy_label: lang.text("window.account.copy_wallet_address"),
        actions,
        dispatcher,
        lang,
    };

    if let Some(handle) = list_handle
        .as_ref()
        .filter(|h| ctx.window.is_alive(h.root()))
    {
        handle.sync_theme(ctx.window, &ctx.theme);
        handle.sync_rows(ctx, &model, |ctx, slot, index| {
            let Some(item) = feed.get(index) else {
                return;
            };
            render_transfer_row(
                ctx,
                slot,
                item,
                flash_event_id == Some(item.event_id.as_str()),
                &row_env,
            );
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

    let on_scroll: Option<ScrollCallback> = {
        let queue = Rc::clone(actions);
        let wake = dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            queue.borrow_mut().push(UiAction::ScrollFeed(delta_y));
            wake.wake();
        })))
    };
    let on_scroll_to: Option<ScrollCallback> = {
        let queue = Rc::clone(actions);
        let wake = dispatcher.clone();
        Some(Rc::new(RefCell::new(move |next_y: f32| {
            queue.borrow_mut().push(UiAction::SetScrollY(next_y));
            wake.wake();
        })))
    };

    let handle = VirtualList::new(lang.text("widget.ethereum_wallet.scroll_transfers"))
        .separators(true)
        .empty_title(lang.text("common.no_data"))
        .mount(ctx, root, on_scroll, on_scroll_to);
    handle.sync_rows(ctx, &model, |ctx, slot, index| {
        let Some(item) = feed.get(index) else {
            return;
        };
        render_transfer_row(
            ctx,
            slot,
            item,
            flash_event_id == Some(item.event_id.as_str()),
            &row_env,
        );
    });
    *list_handle = Some(handle);

    clear_subtree_layout_cache(ctx, body_slot);
}

struct TransferRowEnv<'a> {
    monitored: &'a AHashSet<SmolStr>,
    time_zone: UtcOffset,
    from_label: SmolStr,
    to_label: SmolStr,
    copy_label: SmolStr,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

fn render_transfer_row(
    ctx: &mut UiContext<'_>,
    slot: NodeId,
    item: &TransferItem,
    should_flash: bool,
    env: &TransferRowEnv<'_>,
) {
    let direction = item.direction(env.monitored);
    let formatted_time = item.formatted_time(env.time_zone);
    let formatted_amount = item.formatted_amount();
    let row_a11y = t!(
        env.lang.translate(),
        "widget.ethereum_wallet.transfer",
        amount = formatted_amount,
        time = formatted_time
    );
    ctx.set_a11y(slot, accesskit::Role::ListItem, row_a11y, None);

    let row_visual = ctx.theme.surface_visual(SurfaceRole::FlatRow);
    let row = ctx.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(TRANSFER_ROW_HEIGHT_PX))
            .padding(LogicalEdges::xy(px(10.0), px(7.0)))
            .gap(px(0.0), px(3.0))
            .overflow_hidden(),
        row_visual,
    );

    if should_flash {
        match direction {
            TransferDirection::Incoming => {
                ctx.trigger_tick_flash(row, true);
            }
            TransferDirection::Outgoing => {
                ctx.trigger_tick_flash(row, false);
            }
            TransferDirection::Internal | TransferDirection::Transfer => {
                let peak = ctx.theme.palette.accent_soft;
                ctx.animate_fill(row, peak, Color::TRANSPARENT, 0.42);
            }
        }
    }

    let header_h = ControlSize::Xs.height();
    let header = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(header_h)
            .align_center()
            .gap(px(6.0), px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let dir_tone = match direction {
        TransferDirection::Incoming => BadgeTone::Up,
        TransferDirection::Outgoing => BadgeTone::Down,
        TransferDirection::Internal => BadgeTone::Info,
        TransferDirection::Transfer => BadgeTone::Neutral,
    };
    Badge::new(direction.badge_label())
        .tone(dir_tone)
        .mount(ctx, header);

    Badge::new(item.token_symbol.clone())
        .tone(BadgeTone::Accent)
        .mount(ctx, header);

    let mut amount_style = ctx
        .theme
        .text_style(TextRole::Numeric, ctx.theme.palette.text_primary)
        .with_weight(600);
    amount_style.wrap = TextWrap::NoWrap;
    amount_style.overflow = TextOverflow::Ellipsis;
    amount_style.max_lines = Some(1);
    ctx.mount_text_styled(
        header,
        item.amount.clone(),
        amount_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );

    let mut time_style = ctx
        .theme
        .text_style(TextRole::NumericCompact, ctx.theme.palette.text_muted);
    time_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        header,
        formatted_time,
        time_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let action_strip = ctx.mount_box(
        header,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(4.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let primary_address = item.primary_address(env.monitored);
    if let Some(primary) = primary_address {
        let copy_addr = primary.clone();
        let copy_queue = Rc::clone(env.actions);
        let copy_wake = env.dispatcher.clone();
        let copy_label = &env.copy_label;
        IconButton::new(IconName::Copy, format_smolstr!("{copy_label} {primary}"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_strip, move || {
                copy_queue
                    .borrow_mut()
                    .push(UiAction::CopyText(copy_addr.clone()));
                copy_wake.wake();
            });
    }

    let open_url = item.explorer_url(env.monitored);
    let url_queue = Rc::clone(env.actions);
    let url_wake = env.dispatcher.clone();
    let etherscan_a11y = primary_address.map_or_else(
        || format_smolstr!("Etherscan {}", item.tx_hash),
        |addr| format_smolstr!("Etherscan {addr}"),
    );
    IconButton::new(IconName::ExternalLink, etherscan_a11y)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, action_strip, move || {
            url_queue
                .borrow_mut()
                .push(UiAction::OpenUrl(open_url.clone()));
            url_wake.wake();
        });

    render_address_line(
        ctx,
        row,
        &env.from_label,
        item.from_address.as_ref(),
        item.is_from_monitored(env.monitored),
        env.actions,
        env.dispatcher,
    );
    render_address_line(
        ctx,
        row,
        &env.to_label,
        item.to_address.as_ref(),
        item.is_to_monitored(env.monitored),
        env.actions,
        env.dispatcher,
    );
}

fn render_address_line(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: &SmolStr,
    address: Option<&SmolStr>,
    is_monitored: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
) {
    let line = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(17.0))
            .align_center()
            .gap(px(6.0), px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut label_style = ctx
        .theme
        .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        line,
        label.clone(),
        label_style,
        LayoutStyle::default().width(px(36.0)).flex_shrink(0.0),
    );

    let addr_color = if is_monitored {
        ctx.theme.palette.text_primary
    } else {
        ctx.theme.palette.text_secondary
    };
    let mut addr_style = ctx.theme.text_style(TextRole::Code, addr_color);
    addr_style.wrap = TextWrap::NoWrap;
    addr_style.overflow = TextOverflow::Ellipsis;
    addr_style.max_lines = Some(1);

    let addr_box = ctx.mount_box(
        line,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0)
            .align_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let text = match address {
        Some(addr) => {
            ctx.set_cursor(addr_box, Cursor::Pointer);
            let addr_copy = addr.clone();
            let queue = Rc::clone(actions);
            let wake = dispatcher.clone();
            wire_click_handler(ctx, addr_box, false, move || {
                queue
                    .borrow_mut()
                    .push(UiAction::CopyText(addr_copy.clone()));
                wake.wake();
            });
            addr.clone()
        }
        None => SmolStr::new_static("--"),
    };

    ctx.mount_text_styled(
        addr_box,
        text,
        addr_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );
}
