use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use data_core::{address::EvmAddress, decimal::Decimal};
use market_model::{
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::{VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::wire_click_handler,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::{LanguageState, VenueHostRequest},
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, WidgetStatusState,
        decode_connect_venue, venue_waiting_notice,
    },
};

use crate::{
    config::{HyperliquidWalletConfig, sanitize_addresses, validate_add_address},
    detail::{
        DetailActionQueue, DetailRenderState, DetailUiAction, DetailUiCache, render_detail_page,
    },
    dialog::{
        DialogAction, DialogActionQueue, ManageWalletsDialog, clear_children_and_cache,
        clear_layout_cache_recursive,
    },
    model::{
        ACCOUNT_HEADER_HEIGHT, DetailSnapshot, DetailTab, HyperliquidWalletWarm, TimelineSnapshot,
        WALLET_CARD_HEIGHT, WalletError, WalletOverviewSnapshot, WalletPage,
        hyperliquid_wallet_routes,
    },
    service::{HyperliquidWalletService, WalletServiceEvent},
    timeline::{TIMELINE_HEIGHT, TimelineChartInput, build_timeline_chart, mount_timeline_tooltip},
};

#[derive(Clone, Debug)]
enum OverviewUiAction {
    OpenManageDialog,
    RetryAllFailed,
    OpenDetail(EvmAddress),
    CopyAddress(EvmAddress),
    RetryWallet(EvmAddress),
    DeleteWallet(EvmAddress),
    ScrollOverview(f32),
    SetOverviewScrollY(f32),
    TimelineHover {
        address: EvmAddress,
        world_pos: LogicalPoint,
    },
    TimelineLeave(EvmAddress),
}

type OverviewActionQueue = Rc<RefCell<Vec<OverviewUiAction>>>;

#[derive(Default)]
struct OverviewRowState {
    generation: u64,
    stream_running: bool,
    overview: Option<Arc<WalletOverviewSnapshot>>,
    timeline: Option<Arc<TimelineSnapshot>>,
    error: Option<WalletError>,
    pending_flash: Option<bool>,
}

#[derive(Default)]
struct DetailSlotState {
    generation: u64,
    loading: bool,
    snapshot: Option<Arc<DetailSnapshot>>,
    error: Option<WalletError>,
}

#[derive(Clone, Copy)]
struct MountedTimelineSlot {
    container: NodeId,
    canvas: NodeId,
    tooltip_slot: NodeId,
    hover_card: Option<NodeId>,
}

pub struct HyperliquidWalletWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    addresses: Vec<EvmAddress>,
    overviews: AHashMap<EvmAddress, OverviewRowState>,
    details: AHashMap<(EvmAddress, DetailTab), DetailSlotState>,
    page: WalletPage,
    overview_scroll_y: f32,
    overview_list_handle: Option<VirtualListHandle>,
    detail_scroll_y: f32,
    detail_cache: Option<DetailUiCache>,
    catalog: Option<Arc<dyn CatalogReader>>,
    wallet_source: Option<Arc<dyn HyperliquidWalletSource>>,
    service: Option<HyperliquidWalletService>,
    routes_loaded: bool,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_venue_tracker_gen: u64,
    last_time_zone: UtcOffset,
    last_body_size: LogicalSize,
    overview_actions: OverviewActionQueue,
    detail_actions: DetailActionQueue,
    dialog_actions: DialogActionQueue,
    dialog: Option<ManageWalletsDialog>,
    timeline_slots: AHashMap<EvmAddress, MountedTimelineSlot>,
    hovered_timeline: Option<(EvmAddress, LogicalPoint)>,
    active_hover_card: Option<NodeId>,
    pending_config_dirty: bool,
    ui_dirty: bool,
    toolbar_dirty: bool,
}

impl HyperliquidWalletWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.wallet_source.is_none() {
            self.wallet_source = ctx.host.service::<dyn HyperliquidWalletSource>();
        }
        if self.service.is_none()
            && let (Some(catalog), Some(wallet_source)) = (&self.catalog, &self.wallet_source)
        {
            self.service = Some(HyperliquidWalletService::new(
                Arc::clone(catalog),
                Arc::clone(wallet_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn failed_overview_count(&self) -> usize {
        self.addresses
            .iter()
            .filter(|addr| {
                self.overviews
                    .get(*addr)
                    .is_some_and(|row| row.error.is_some())
            })
            .count()
    }

    fn reconcile_catalog(&mut self, ctx: &WidgetContext<'_>) {
        self.ensure_service(ctx);
        let was_loaded = self.routes_loaded;
        let now_loaded = self.wallet_source.is_some()
            && self
                .catalog
                .as_deref()
                .is_some_and(|cat| !hyperliquid_wallet_routes(cat).is_empty());
        self.routes_loaded = now_loaded;

        if !now_loaded {
            if let Some(service) = self.service.as_mut() {
                service.stop_all();
            }
            for row in self.overviews.values_mut() {
                row.stream_running = false;
            }
            for detail in self.details.values_mut() {
                detail.loading = false;
            }
        } else {
            let restart_all = !was_loaded;
            let addresses = self.addresses.clone();
            for address in addresses {
                let row = self.overviews.entry(address).or_default();
                if restart_all || (!row.stream_running && row.error.is_none()) {
                    row.generation = row.generation.wrapping_add(1).max(1);
                    row.stream_running = true;
                    row.error = None;
                    let generation = row.generation;
                    if let Some(service) = self.service.as_mut() {
                        service.start_overview(address, generation);
                    }
                }
            }
            if let WalletPage::Detail { address, tab } = self.page {
                let entry = self.details.entry((address, tab)).or_default();
                if restart_all
                    || (entry.snapshot.is_none() && !entry.loading && entry.error.is_none())
                {
                    entry.generation = entry.generation.wrapping_add(1).max(1);
                    entry.loading = true;
                    entry.error = None;
                    let generation = entry.generation;
                    if let Some(service) = self.service.as_mut() {
                        service.start_detail(address, tab, generation);
                    }
                }
            }
        }

        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = self.catalog.as_ref().map(|cat| cat.snapshot().generation());
        self.ui_dirty = true;
        self.toolbar_dirty = true;
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        if !self.routes_loaded {
            let notice = venue_waiting_notice(
                VenueId::Hyperliquid,
                &ctx.host.venue_state(VenueId::Hyperliquid),
                ctx.host.needs_credentials(VenueId::Hyperliquid),
                &ctx.host.language,
                None,
            );
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }
        ctx.set_status(WidgetStatusState::Ready, true);
    }

    fn mount_toolbar(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.header_slot);

        if matches!(self.page, WalletPage::Overview) && self.routes_loaded {
            let failed_count = self.failed_overview_count();
            if failed_count > 0 {
                let retry_label = if failed_count == 1 {
                    i18n::t!(
                        ctx.host.language.translate(),
                        "widget.hyperliquid_wallet.retry_failed_one",
                        value = failed_count
                    )
                } else {
                    i18n::t!(
                        ctx.host.language.translate(),
                        "widget.hyperliquid_wallet.retry_failed",
                        value = failed_count
                    )
                };
                let actions = Rc::clone(&self.overview_actions);
                let wake = ctx.host.dispatcher.clone();
                IconButton::new(IconName::Refresh, retry_label)
                    .tone(ButtonTone::Default)
                    .icon_color(ctx.ui.theme.palette.danger)
                    .size(ControlSize::Xs)
                    .mount_with(&mut ctx.ui, self.header_slot, move || {
                        actions.borrow_mut().push(OverviewUiAction::RetryAllFailed);
                        wake.wake();
                    });
            }

            let manage_actions = Rc::clone(&self.overview_actions);
            let manage_wake = ctx.host.dispatcher.clone();
            IconButton::new(
                IconName::Settings,
                ctx.text("widget.hyperliquid_wallet.manage_addresses"),
            )
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx.ui, self.header_slot, move || {
                manage_actions
                    .borrow_mut()
                    .push(OverviewUiAction::OpenManageDialog);
                manage_wake.wake();
            });
        }

        clear_layout_cache_recursive(&mut ctx.ui, self.header_slot);
        self.toolbar_dirty = false;
    }

    fn clear_active_hover_card(&mut self, ui: &mut UiContext<'_>) {
        if let Some(card) = self.active_hover_card.take()
            && ui.window.is_alive(card)
        {
            ui.remove_node(card);
        }
    }

    fn flush_render(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_surface_status(ctx);
        if self.toolbar_dirty {
            self.mount_toolbar(ctx);
        }
        self.clear_active_hover_card(&mut ctx.ui);
        self.timeline_slots.clear();

        let body_geom = ctx.ui.window.node_geometry(self.body_slot);
        let body_w = body_geom
            .map(|g| g.world_rect.size.width.value())
            .filter(|w| *w > 40.0)
            .unwrap_or_else(|| ctx.ui.window.viewport().width.value().max(360.0));
        let body_h = body_geom
            .map(|g| g.world_rect.size.height.value())
            .filter(|h| *h > 40.0)
            .unwrap_or_else(|| (ctx.ui.window.viewport().height.value() - 40.0).max(240.0));

        match self.page {
            WalletPage::Overview => {
                self.detail_cache = None;
                self.render_overview(ctx, body_w, body_h);
            }
            WalletPage::Detail { address, tab } => {
                self.overview_list_handle = None;
                let detail_state = self.details.get(&(address, tab));
                let mut render_state = DetailRenderState {
                    address,
                    tab,
                    snapshot: detail_state.and_then(|s| s.snapshot.as_ref()),
                    loading: detail_state.is_none_or(|s| s.loading),
                    error: detail_state.and_then(|s| s.error.as_ref()),
                    scroll_y: &mut self.detail_scroll_y,
                    body_width: body_w,
                    body_height: body_h,
                    time_zone: self.last_time_zone,
                    cache: &mut self.detail_cache,
                    lang: &ctx.host.language,
                    actions: &self.detail_actions,
                    dispatcher: &ctx.host.dispatcher,
                };
                render_detail_page(&mut ctx.ui, self.body_slot, &mut render_state);
            }
        }

        for row in self.overviews.values_mut() {
            row.pending_flash = None;
        }
        clear_layout_cache_recursive(&mut ctx.ui, self.body_slot);
        self.ui_dirty = false;
    }

    fn render_overview(&mut self, ctx: &mut WidgetContext<'_>, body_w: f32, body_h: f32) {
        if self.addresses.is_empty() {
            self.overview_list_handle = None;
            clear_children_and_cache(&mut ctx.ui, self.body_slot);
            let parent = ctx.ui.mount_box(
                self.body_slot,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let empty_wrap = ctx.ui.mount_box(
                parent,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(12.0))
                    .padding(LogicalEdges::all(px(16.0))),
                VisualStyle::default(),
            );
            EmptyState::new(ctx.text("widget.hyperliquid_wallet.empty_monitored"))
                .icon(Some(IconName::Wallet))
                .mount(&mut ctx.ui, empty_wrap);
            let actions = Rc::clone(&self.overview_actions);
            let wake = ctx.host.dispatcher.clone();
            Button::new(ctx.text("widget.hyperliquid_wallet.add"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .leading_icon(IconName::Plus)
                .mount_with(&mut ctx.ui, empty_wrap, move || {
                    actions
                        .borrow_mut()
                        .push(OverviewUiAction::OpenManageDialog);
                    wake.wake();
                });
            return;
        }

        let mut model = VirtualListModel::uniform(
            self.addresses.len(),
            px(WALLET_CARD_HEIGHT),
            px(body_h.max(WALLET_CARD_HEIGHT)),
        );
        model.scroll_by(self.overview_scroll_y);
        self.overview_scroll_y = model.scroll_y.value();

        let addresses = self.addresses.clone();
        let hovered = self.hovered_timeline;
        let time_zone = self.last_time_zone;
        let lang = &ctx.host.language;
        let dispatcher = &ctx.host.dispatcher;
        let actions = &self.overview_actions;
        let overviews = &self.overviews;
        let mut mounted_slots: AHashMap<EvmAddress, MountedTimelineSlot> =
            AHashMap::with_capacity(addresses.len());
        let mut active_hover_card = None;

        let handle = if let Some(existing) = self
            .overview_list_handle
            .as_ref()
            .filter(|h| ctx.ui.window.is_alive(h.root()))
            .cloned()
        {
            existing.sync_theme(ctx.ui.window, &ctx.ui.theme);
            existing
        } else {
            clear_children_and_cache(&mut ctx.ui, self.body_slot);
            let parent = ctx.ui.mount_box(
                self.body_slot,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let scroll_cb: Option<ScrollCallback> = {
                let actions = Rc::clone(&self.overview_actions);
                let wake = ctx.host.dispatcher.clone();
                Some(Rc::new(RefCell::new(move |delta_y: f32| {
                    actions
                        .borrow_mut()
                        .push(OverviewUiAction::ScrollOverview(delta_y));
                    wake.wake();
                })))
            };
            let scroll_to_cb: Option<ScrollCallback> = {
                let actions = Rc::clone(&self.overview_actions);
                let wake = ctx.host.dispatcher.clone();
                Some(Rc::new(RefCell::new(move |next_y: f32| {
                    actions
                        .borrow_mut()
                        .push(OverviewUiAction::SetOverviewScrollY(next_y));
                    wake.wake();
                })))
            };
            let mounted = VirtualList::new(lang.text("widget.hyperliquid_wallet.scroll_rows"))
                .separators(true)
                .mount(&mut ctx.ui, parent, scroll_cb, scroll_to_cb);
            self.overview_list_handle = Some(mounted.clone());
            mounted
        };

        handle.sync_rows(&mut ctx.ui, &model, |ui, slot, idx| {
            let Some(&address) = addresses.get(idx) else {
                return;
            };
            let row_state = overviews.get(&address);
            let pointer_local = hovered
                .filter(|(addr, _)| *addr == address)
                .map(|(_, local)| local);
            if let Some(tl_slot) = mount_overview_card(
                ui,
                OverviewCardParams {
                    parent: slot,
                    address,
                    row_state,
                    card_width: body_w,
                    pointer_local,
                    time_zone,
                    lang,
                    actions,
                    dispatcher,
                },
            ) {
                if tl_slot.hover_card.is_some() {
                    active_hover_card = tl_slot.hover_card;
                }
                mounted_slots.insert(address, tl_slot);
            }
        });

        self.active_hover_card = active_hover_card;
        self.timeline_slots = mounted_slots;
    }

    fn update_timeline_hover_in_place(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        address: EvmAddress,
        local_pos: Option<LogicalPoint>,
    ) {
        let Some(&slot) = self.timeline_slots.get(&address) else {
            return;
        };
        if !ctx.ui.window.is_alive(slot.container)
            || !ctx.ui.window.is_alive(slot.canvas)
            || !ctx.ui.window.is_alive(slot.tooltip_slot)
        {
            return;
        }
        let Some(row) = self.overviews.get(&address) else {
            return;
        };
        let (Some(overview), Some(timeline)) = (&row.overview, &row.timeline) else {
            return;
        };
        let (canvas_w, canvas_h) = ctx
            .ui
            .window
            .node_geometry(slot.container)
            .map(|g| {
                (
                    g.world_rect.size.width.value().max(160.0),
                    g.world_rect.size.height.value().max(TIMELINE_HEIGHT),
                )
            })
            .unwrap_or((
                self.last_body_size.width.value().max(320.0),
                TIMELINE_HEIGHT,
            ));

        let built = build_timeline_chart(TimelineChartInput {
            snapshot: timeline,
            precision: &overview.precision,
            canvas_w,
            canvas_h,
            pointer_local: local_pos,
            time_zone: self.last_time_zone,
            theme: &ctx.ui.theme,
            lang: &ctx.host.language,
        });

        ctx.ui.window.set_chart(slot.canvas, built.content);
        self.clear_active_hover_card(&mut ctx.ui);
        clear_children_and_cache(&mut ctx.ui, slot.tooltip_slot);
        if let Some(tooltip) = &built.tooltip {
            let card =
                mount_timeline_tooltip(&mut ctx.ui, slot.tooltip_slot, canvas_w, canvas_h, tooltip);
            self.active_hover_card = Some(card);
            clear_layout_cache_recursive(&mut ctx.ui, slot.tooltip_slot);
        }
        ctx.ui.window.mark_scene_dirty();
    }

    fn start_overview_for(&mut self, address: EvmAddress) {
        let row = self.overviews.entry(address).or_default();
        row.generation = row.generation.wrapping_add(1).max(1);
        row.error = None;
        if self.routes_loaded {
            row.stream_running = true;
            let generation = row.generation;
            if let Some(service) = self.service.as_mut() {
                service.start_overview(address, generation);
            }
        }
    }

    fn open_detail(&mut self, address: EvmAddress, tab: DetailTab) {
        self.hovered_timeline = None;
        self.page = WalletPage::Detail { address, tab };
        self.detail_scroll_y = 0.0;
        let entry = self.details.entry((address, tab)).or_default();
        if entry.snapshot.is_none() && !entry.loading {
            entry.generation = entry.generation.wrapping_add(1).max(1);
            entry.loading = true;
            entry.error = None;
            let generation = entry.generation;
            if self.routes_loaded
                && let Some(service) = self.service.as_mut()
            {
                service.start_detail(address, tab, generation);
            }
        }
        self.toolbar_dirty = true;
        self.ui_dirty = true;
    }

    fn refresh_active_detail(&mut self) {
        let WalletPage::Detail { address, tab } = self.page else {
            return;
        };
        let entry = self.details.entry((address, tab)).or_default();
        entry.generation = entry.generation.wrapping_add(1).max(1);
        entry.loading = true;
        entry.error = None;
        let generation = entry.generation;
        if self.routes_loaded
            && let Some(service) = self.service.as_mut()
        {
            service.start_detail(address, tab, generation);
        }
        self.ui_dirty = true;
    }

    fn delete_address(&mut self, address: EvmAddress, ctx: &mut WidgetContext<'_>) {
        let Some(pos) = self.addresses.iter().position(|a| *a == address) else {
            return;
        };
        self.addresses.remove(pos);
        if let Some(service) = self.service.as_mut() {
            service.stop_wallet(address);
        }
        self.overviews.remove(&address);
        self.details.retain(|(addr, _), _| *addr != address);
        if self
            .hovered_timeline
            .is_some_and(|(addr, _)| addr == address)
        {
            self.hovered_timeline = None;
        }
        if matches!(self.page, WalletPage::Detail { address: current, .. } if current == address) {
            self.page = WalletPage::Overview;
            self.detail_scroll_y = 0.0;
        }
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_body_dirty();
        }
        ctx.mark_config_dirty();
        self.toolbar_dirty = true;
        self.ui_dirty = true;
    }

    fn drain_service_events(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        for event in service.drain_events() {
            match event {
                WalletServiceEvent::OverviewSnapshot {
                    address,
                    generation,
                    snapshot,
                    live_update,
                } => {
                    if let Some(row) = self.overviews.get_mut(&address)
                        && row.generation == generation
                    {
                        if live_update {
                            let positive = snapshot
                                .summary
                                .unrealized_pnl
                                .is_none_or(|pnl| pnl >= Decimal::ZERO);
                            row.pending_flash = Some(positive);
                        }
                        row.overview = Some(snapshot);
                        row.error = None;
                        self.toolbar_dirty = true;
                        self.ui_dirty = true;
                    }
                }
                WalletServiceEvent::TimelineSnapshot {
                    address,
                    generation,
                    snapshot,
                } => {
                    if let Some(row) = self.overviews.get_mut(&address)
                        && row.generation == generation
                    {
                        row.timeline = Some(snapshot);
                        self.ui_dirty = true;
                    }
                }
                WalletServiceEvent::OverviewFailed {
                    address,
                    generation,
                    error,
                } => {
                    if let Some(row) = self.overviews.get_mut(&address)
                        && row.generation == generation
                    {
                        row.error = Some(error);
                        row.stream_running = false;
                        self.toolbar_dirty = true;
                        self.ui_dirty = true;
                    }
                }
                WalletServiceEvent::DetailSnapshot {
                    address,
                    tab,
                    generation,
                    snapshot,
                } => {
                    if let Some(entry) = self.details.get_mut(&(address, tab))
                        && entry.generation == generation
                    {
                        entry.snapshot = Some(snapshot);
                        entry.loading = false;
                        entry.error = None;
                        self.ui_dirty = true;
                    }
                }
                WalletServiceEvent::DetailFailed {
                    address,
                    tab,
                    generation,
                    error,
                } => {
                    if let Some(entry) = self.details.get_mut(&(address, tab))
                        && entry.generation == generation
                    {
                        entry.loading = false;
                        entry.error = Some(error);
                        self.ui_dirty = true;
                    }
                }
            }
        }
    }

    fn drain_overview_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let pending: Vec<OverviewUiAction> =
            std::mem::take(&mut *self.overview_actions.borrow_mut());
        for action in pending {
            match action {
                OverviewUiAction::OpenManageDialog => {
                    if self.dialog.is_none() {
                        self.dialog = Some(ManageWalletsDialog::new());
                    }
                }
                OverviewUiAction::RetryAllFailed => {
                    let failed: Vec<EvmAddress> = self
                        .addresses
                        .iter()
                        .filter(|addr| {
                            self.overviews
                                .get(*addr)
                                .is_some_and(|row| row.error.is_some())
                        })
                        .copied()
                        .collect();
                    for addr in failed {
                        self.start_overview_for(addr);
                    }
                    self.toolbar_dirty = true;
                    self.ui_dirty = true;
                }
                OverviewUiAction::OpenDetail(address) => {
                    self.open_detail(address, DetailTab::Spot);
                }
                OverviewUiAction::CopyAddress(address) => {
                    let hex = address.to_hex();
                    ctx.host.set_clipboard(hex.as_str());
                }
                OverviewUiAction::RetryWallet(address) => {
                    self.start_overview_for(address);
                    self.toolbar_dirty = true;
                    self.ui_dirty = true;
                }
                OverviewUiAction::DeleteWallet(address) => {
                    self.delete_address(address, ctx);
                }
                OverviewUiAction::ScrollOverview(delta_y) => {
                    if delta_y.is_finite() && delta_y != 0.0 {
                        let next = (self.overview_scroll_y + delta_y).max(0.0);
                        if (next - self.overview_scroll_y).abs() > 0.25 {
                            self.overview_scroll_y = next;
                            self.hovered_timeline = None;
                            self.ui_dirty = true;
                        }
                    }
                }
                OverviewUiAction::SetOverviewScrollY(next_y) => {
                    if next_y.is_finite() {
                        let next = next_y.max(0.0);
                        if (next - self.overview_scroll_y).abs() > 0.25 {
                            self.overview_scroll_y = next;
                            self.hovered_timeline = None;
                            self.ui_dirty = true;
                        }
                    }
                }
                OverviewUiAction::TimelineHover { address, world_pos } => {
                    if let Some(&slot) = self.timeline_slots.get(&address)
                        && let Some(geom) = ctx.ui.window.node_geometry(slot.container)
                    {
                        let local = LogicalPoint::new(
                            px(world_pos.x.value() - geom.world_rect.origin.x.value()),
                            px(world_pos.y.value() - geom.world_rect.origin.y.value()),
                        );
                        self.hovered_timeline = Some((address, local));
                        self.update_timeline_hover_in_place(ctx, address, Some(local));
                    }
                }
                OverviewUiAction::TimelineLeave(address) => {
                    if self
                        .hovered_timeline
                        .is_some_and(|(addr, _)| addr == address)
                    {
                        self.hovered_timeline = None;
                        self.update_timeline_hover_in_place(ctx, address, None);
                    }
                }
            }
        }
    }

    fn drain_detail_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let pending: Vec<DetailUiAction> = std::mem::take(&mut *self.detail_actions.borrow_mut());
        for action in pending {
            match action {
                DetailUiAction::Back => {
                    if let Some(service) = self.service.as_mut() {
                        service.stop_all_details(&self.addresses);
                    }
                    self.page = WalletPage::Overview;
                    self.detail_scroll_y = 0.0;
                    self.toolbar_dirty = true;
                    self.ui_dirty = true;
                }
                DetailUiAction::CopyAddress(address) => {
                    let hex = address.to_hex();
                    ctx.host.set_clipboard(hex.as_str());
                }
                DetailUiAction::Refresh | DetailUiAction::Retry => {
                    self.refresh_active_detail();
                }
                DetailUiAction::SelectTab(next_tab) => {
                    if let WalletPage::Detail { address, tab } = self.page
                        && tab != next_tab
                    {
                        self.open_detail(address, next_tab);
                    }
                }
                DetailUiAction::Scroll(delta_y) => {
                    if delta_y.is_finite() && delta_y != 0.0 {
                        let next = (self.detail_scroll_y + delta_y).max(0.0);
                        if (next - self.detail_scroll_y).abs() > 0.25 {
                            self.detail_scroll_y = next;
                            self.ui_dirty = true;
                        }
                    }
                }
                DetailUiAction::SetScrollY(next_y) => {
                    if next_y.is_finite() {
                        let next = next_y.max(0.0);
                        if (next - self.detail_scroll_y).abs() > 0.25 {
                            self.detail_scroll_y = next;
                            self.ui_dirty = true;
                        }
                    }
                }
            }
        }
    }

    fn drain_dialog_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let pending: Vec<DialogAction> = std::mem::take(&mut *self.dialog_actions.borrow_mut());
        for action in pending {
            match action {
                DialogAction::Close => {
                    if let Some(mut dialog) = self.dialog.take() {
                        dialog.close(&mut ctx.ui);
                    }
                }
                DialogAction::InputChanged(next) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_input_text(next);
                    }
                }
                DialogAction::SubmitAddress => {
                    let typed = self
                        .dialog
                        .as_ref()
                        .map(|d| SmolStr::new(d.input_text()))
                        .unwrap_or_default();
                    match validate_add_address(&self.addresses, typed.as_str()) {
                        Ok(address) => {
                            self.addresses.push(address);
                            self.ensure_service(ctx);
                            self.start_overview_for(address);
                            ctx.mark_config_dirty();
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.clear_input();
                            }
                            self.toolbar_dirty = true;
                            self.ui_dirty = true;
                        }
                        Err(err) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_error(Some(err));
                            }
                        }
                    }
                }
                DialogAction::RemoveAddress(address) => {
                    self.delete_address(address, ctx);
                }
                DialogAction::ScrollList(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_list(delta_y);
                    }
                }
                DialogAction::SetScrollY(next_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_scroll_y(next_y);
                    }
                }
            }
        }
    }
}

impl Widget for HyperliquidWalletWidget {
    type Config = HyperliquidWalletConfig;
    type Warm = HyperliquidWalletWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.hyperliquid_wallet"),
        "widget.names.hyperliquid_wallet",
        WidgetCategory::Wallets,
        IconName::Wallet,
        HyperliquidWalletConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.hyperliquid_wallet")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(360.0, 240.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let (addresses, config_changed) = sanitize_addresses(init.config.addresses);
        let mut warm = init.warm.unwrap_or_default();
        let mut overviews: AHashMap<EvmAddress, OverviewRowState> =
            AHashMap::with_capacity(addresses.len());
        for &addr in &addresses {
            overviews.insert(
                addr,
                OverviewRowState {
                    generation: 0,
                    stream_running: false,
                    overview: warm.overviews.remove(&addr),
                    timeline: warm.timelines.remove(&addr),
                    error: None,
                    pending_flash: None,
                },
            );
        }
        let mut details: AHashMap<(EvmAddress, DetailTab), DetailSlotState> =
            AHashMap::with_capacity(warm.details.len());
        for ((addr, tab), snap) in warm.details {
            if addresses.contains(&addr) {
                details.insert(
                    (addr, tab),
                    DetailSlotState {
                        generation: 0,
                        loading: false,
                        snapshot: Some(snap),
                        error: None,
                    },
                );
            }
        }
        let page = match warm.page {
            WalletPage::Detail { address, tab } if addresses.contains(&address) => {
                WalletPage::Detail { address, tab }
            }
            _ => WalletPage::Overview,
        };

        let catalog = ctx.host.service::<dyn CatalogReader>();
        let wallet_source = ctx.host.service::<dyn HyperliquidWalletSource>();
        let service = match (&catalog, &wallet_source) {
            (Some(cat), Some(ws)) => Some(HyperliquidWalletService::new(
                Arc::clone(cat),
                Arc::clone(ws),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )),
            _ => None,
        };
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            addresses,
            overviews,
            details,
            page,
            overview_scroll_y: warm.overview_scroll_y,
            overview_list_handle: None,
            detail_scroll_y: 0.0,
            detail_cache: None,
            catalog,
            wallet_source,
            service,
            routes_loaded: false,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_time_zone,
            last_body_size: LogicalSize::ZERO,
            overview_actions: Rc::new(RefCell::new(Vec::new())),
            detail_actions: Rc::new(RefCell::new(Vec::new())),
            dialog_actions: Rc::new(RefCell::new(Vec::new())),
            dialog: None,
            timeline_slots: AHashMap::new(),
            hovered_timeline: None,
            active_hover_card: None,
            pending_config_dirty: config_changed,
            ui_dirty: true,
            toolbar_dirty: true,
        };

        widget.reconcile_catalog(ctx);
        widget.flush_render(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        if let Some(dialog) = self.dialog.as_ref()
            && dialog.was_dismissed_externally(&ctx.ui)
            && self.dialog_actions.borrow().is_empty()
            && let Some(mut old) = self.dialog.take()
        {
            old.close(&mut ctx.ui);
        }

        if self.catalog.is_none() || self.wallet_source.is_none() {
            self.ensure_service(ctx);
            if self.service.is_some() {
                self.reconcile_catalog(ctx);
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|cat| cat.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx);
        }

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_tracker_gen {
            self.last_venue_tracker_gen = venue_gen;
            self.ui_dirty = true;
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.ui_dirty = true;
        }

        self.drain_service_events();
        self.drain_dialog_actions(ctx);
        self.drain_overview_actions(ctx);
        self.drain_detail_actions(ctx);

        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let size = geom.world_rect.size;
            if size.width.value() > 1.0
                && size.height.value() > 1.0
                && ((size.width.value() - self.last_body_size.width.value()).abs() > 1.0
                    || (size.height.value() - self.last_body_size.height.value()).abs() > 1.0)
            {
                self.last_body_size = size;
                self.ui_dirty = true;
            }
        }

        if self.ui_dirty || self.toolbar_dirty {
            self.flush_render(ctx);
        }

        if let Some(dialog) = self.dialog.as_mut() {
            dialog.sync_ui(
                &mut ctx.ui,
                &self.addresses,
                &self.dialog_actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_catalog(ctx);
        match self.page {
            WalletPage::Overview => {
                let addresses = self.addresses.clone();
                for addr in addresses {
                    self.start_overview_for(addr);
                }
            }
            WalletPage::Detail { .. } => {
                self.refresh_active_detail();
            }
        }
        self.toolbar_dirty = true;
        self.flush_render(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.detail_cache = None;
        if let Some(handle) = &self.overview_list_handle {
            handle.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        self.toolbar_dirty = true;
        self.ui_dirty = true;
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.flush_render(ctx);
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_presentation_dirty();
            dialog.sync_ui(
                &mut ctx.ui,
                &self.addresses,
                &self.dialog_actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(VenueId::Hyperliquid));
        } else if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        if self.addresses.is_empty() {
            VenueMask::EMPTY
        } else {
            VenueMask::single(VenueId::Hyperliquid)
        }
    }

    fn config(&self) -> Self::Config {
        HyperliquidWalletConfig {
            addresses: self.addresses.clone(),
        }
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let mut overviews = AHashMap::with_capacity(self.overviews.len());
        let mut timelines = AHashMap::with_capacity(self.overviews.len());
        for (&addr, row) in &self.overviews {
            if let Some(snap) = &row.overview {
                overviews.insert(addr, Arc::clone(snap));
            }
            if let Some(snap) = &row.timeline {
                timelines.insert(addr, Arc::clone(snap));
            }
        }
        let mut details = AHashMap::with_capacity(self.details.len());
        for (&key, slot) in &self.details {
            if let Some(snap) = &slot.snapshot {
                details.insert(key, Arc::clone(snap));
            }
        }
        if overviews.is_empty() && timelines.is_empty() && details.is_empty() {
            return None;
        }
        Some(HyperliquidWalletWarm {
            overviews,
            timelines,
            details,
            page: self.page.clone(),
            overview_scroll_y: self.overview_scroll_y,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop_all();
        }
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        self.clear_active_hover_card(&mut ctx.ui);
        self.timeline_slots.clear();
        self.overview_list_handle = None;
        self.detail_cache = None;
        clear_children_and_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_cache(&mut ctx.ui, self.body_slot);
    }
}

struct OverviewCardParams<'a> {
    parent: NodeId,
    address: EvmAddress,
    row_state: Option<&'a OverviewRowState>,
    card_width: f32,
    pointer_local: Option<LogicalPoint>,
    time_zone: UtcOffset,
    lang: &'a LanguageState,
    actions: &'a OverviewActionQueue,
    dispatcher: &'a Dispatcher,
}

fn mount_overview_card(
    ui: &mut UiContext<'_>,
    params: OverviewCardParams<'_>,
) -> Option<MountedTimelineSlot> {
    let OverviewCardParams {
        parent,
        address,
        row_state,
        card_width,
        pointer_local,
        time_zone,
        lang,
        actions,
        dispatcher,
    } = params;

    let addr_text = address.to_hex();
    let palette = ui.theme.palette;
    let card = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(WALLET_CARD_HEIGHT))
            .flex_shrink(0.0)
            .overflow_hidden(),
        ui.theme.surface_visual(SurfaceRole::FlatRow),
    );
    ui.set_a11y(card, accesskit::Role::Group, addr_text.clone(), None);
    ui.set_focusable(card, FocusPolicy::TabStop);
    ui.set_cursor(card, Cursor::Pointer);

    let open_q = Rc::clone(actions);
    let open_wake = dispatcher.clone();
    wire_click_handler(ui, card, false, move || {
        open_q
            .borrow_mut()
            .push(OverviewUiAction::OpenDetail(address));
        open_wake.wake();
    });

    let summary_area = ui.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(ACCOUNT_HEADER_HEIGHT))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(12.0), px(8.0)))
            .justify_between()
            .gap(px(0.0), px(6.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let top_row = ui.mount_box(
        summary_area,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(26.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let addr_group = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(px(8.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut addr_style = ui.theme.text_style(TextRole::Numeric, palette.text_primary);
    addr_style.wrap = TextWrap::NoWrap;
    addr_style.overflow = TextOverflow::Ellipsis;
    addr_style.max_lines = Some(1);
    ui.mount_text_styled(
        addr_group,
        addr_text.clone(),
        addr_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );

    let overview_snap = row_state.and_then(|r| r.overview.as_ref());
    let overview_err = row_state.and_then(|r| r.error.as_ref());
    let timeline_snap = row_state.and_then(|r| r.timeline.as_ref());

    if overview_err.is_some() && overview_snap.is_some() {
        Badge::new(lang.text("common.retry"))
            .tone(BadgeTone::Danger)
            .mount(ui, addr_group);
    } else if overview_snap.is_none() && overview_err.is_none() {
        Badge::new(lang.text("common.loading"))
            .tone(BadgeTone::Info)
            .mount(ui, addr_group);
    }

    let btn_group = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );

    let copy_label = format_smolstr!(
        "{} {}",
        lang.text("window.account.copy_wallet_address"),
        addr_text
    );
    let copy_q = Rc::clone(actions);
    let copy_wake = dispatcher.clone();
    IconButton::new(IconName::Copy, copy_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ui, btn_group, move || {
            copy_q
                .borrow_mut()
                .push(OverviewUiAction::CopyAddress(address));
            copy_wake.wake();
        });

    if overview_err.is_some() {
        let retry_label = format_smolstr!("{} {}", lang.text("common.retry"), addr_text);
        let retry_q = Rc::clone(actions);
        let retry_wake = dispatcher.clone();
        IconButton::new(IconName::Refresh, retry_label)
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount_with(ui, btn_group, move || {
                retry_q
                    .borrow_mut()
                    .push(OverviewUiAction::RetryWallet(address));
                retry_wake.wake();
            });
    }

    let remove_label = i18n::t!(
        lang.translate(),
        "widget.hyperliquid_wallet.remove_address",
        address = addr_text.as_str()
    );
    let del_q = Rc::clone(actions);
    let del_wake = dispatcher.clone();
    IconButton::new(IconName::Trash, remove_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ui, btn_group, move || {
            del_q
                .borrow_mut()
                .push(OverviewUiAction::DeleteWallet(address));
            del_wake.wake();
        });

    let metrics_row = ui.mount_box(
        summary_area,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_grow(1.0)
            .align_center()
            .gap(px(16.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    if let (Some(err), None) = (overview_err, overview_snap) {
        let err_banner = AlertBanner::new(err.localize(lang), AlertTone::Danger)
            .mount(ui, metrics_row)
            .root();
        let retry_q = Rc::clone(actions);
        let retry_wake = dispatcher.clone();
        Button::new(lang.text("common.retry"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ui, err_banner, move || {
                retry_q
                    .borrow_mut()
                    .push(OverviewUiAction::RetryWallet(address));
                retry_wake.wake();
            });
    } else {
        let (spot_text, perp_text, upnl_text, upnl_color) = match overview_snap {
            Some(snap) => {
                let spot = snap.summary.spot_value.map_or_else(
                    || SmolStr::new_static("--"),
                    |v| snap.precision.format_money(v),
                );
                let perp = snap.summary.perpetual_value.map_or_else(
                    || SmolStr::new_static("--"),
                    |v| snap.precision.format_money(v),
                );
                let (upnl, col) = match snap.summary.unrealized_pnl {
                    Some(v) => {
                        let col = match v.cmp(&Decimal::ZERO) {
                            std::cmp::Ordering::Greater => palette.market_up,
                            std::cmp::Ordering::Less => palette.market_down,
                            std::cmp::Ordering::Equal => palette.text_muted,
                        };
                        (snap.precision.format_money_profit(v), col)
                    }
                    None => (SmolStr::new_static("--"), palette.text_muted),
                };
                (spot, perp, upnl, col)
            }
            None => (
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                palette.text_muted,
            ),
        };

        mount_metric_column(
            ui,
            metrics_row,
            lang.text("widget.hyperliquid_wallet.spot_value"),
            spot_text,
            palette.text_primary,
        );
        mount_metric_column(
            ui,
            metrics_row,
            lang.text("widget.hyperliquid_wallet.perpetual_value"),
            perp_text,
            palette.text_primary,
        );
        let upnl_col = mount_metric_column(
            ui,
            metrics_row,
            lang.text("widget.hyperliquid_wallet.unrealized_pnl"),
            upnl_text,
            upnl_color,
        );
        if let Some(positive) = row_state.and_then(|r| r.pending_flash) {
            ui.trigger_tick_flash(upnl_col, positive);
        }
    }

    Separator::horizontal().mount(ui, card);

    let timeline_box = ui.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(TIMELINE_HEIGHT))
            .flex_shrink(0.0)
            .relative()
            .overflow_hidden(),
        VisualStyle::default().with_background(palette.section_card.with_opacity(0.65)),
    );
    ui.set_a11y(
        timeline_box,
        accesskit::Role::Image,
        format_smolstr!(
            "{} {}",
            lang.text("widget.hyperliquid_wallet.timeline_title"),
            addr_text
        ),
        None,
    );

    let title_node = mount_positioned_label(
        ui,
        timeline_box,
        PositionedLabel {
            text: lang.text("widget.hyperliquid_wallet.timeline_title"),
            color: palette.text_muted,
            x: 8.0,
            y: 6.0,
            width: 180.0,
            align: TextAlign::Start,
        },
    );
    ui.window.set_pointer_transparent(title_node, true);

    let start_label = mount_positioned_label(
        ui,
        timeline_box,
        PositionedLabel {
            text: lang.text("widget.hyperliquid_wallet.timeline_start"),
            color: palette.text_muted,
            x: 6.0,
            y: TIMELINE_HEIGHT * 0.5 - 7.0,
            width: 46.0,
            align: TextAlign::Start,
        },
    );
    ui.window.set_pointer_transparent(start_label, true);

    let end_x = (card_width - 44.0).max(60.0);
    let end_label = mount_positioned_label(
        ui,
        timeline_box,
        PositionedLabel {
            text: lang.text("widget.hyperliquid_wallet.timeline_end"),
            color: palette.text_muted,
            x: end_x,
            y: TIMELINE_HEIGHT * 0.5 - 7.0,
            width: 38.0,
            align: TextAlign::End,
        },
    );
    ui.window.set_pointer_transparent(end_label, true);

    let built = match (overview_snap, timeline_snap) {
        (Some(overview), Some(timeline)) => Some(build_timeline_chart(TimelineChartInput {
            snapshot: timeline,
            precision: &overview.precision,
            canvas_w: card_width,
            canvas_h: TIMELINE_HEIGHT,
            pointer_local,
            time_zone,
            theme: &ui.theme,
            lang,
        })),
        _ => None,
    };

    let chart_content = built
        .as_ref()
        .map(|b| b.content.clone())
        .unwrap_or_default();
    let canvas_node = ui.mount_chart(
        timeline_box,
        chart_content,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
    );

    let tooltip_slot = ui.mount_box(
        timeline_box,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(tooltip_slot, true);
    let hover_card = built
        .as_ref()
        .and_then(|b| b.tooltip.as_ref())
        .map(|tooltip| {
            mount_timeline_tooltip(ui, tooltip_slot, card_width, TIMELINE_HEIGHT, tooltip)
        });

    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let hover_q = Rc::clone(actions);
        let hover_wake = dispatcher.clone();
        ui.window
            .on_event(timeline_box, phase, move |ev, _| match ev.event {
                RoutedEvent::PointerMove { position, .. }
                | RoutedEvent::PointerEnter { position } => {
                    hover_q.borrow_mut().push(OverviewUiAction::TimelineHover {
                        address,
                        world_pos: position,
                    });
                    hover_wake.wake();
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }
    {
        let leave_q = Rc::clone(actions);
        let leave_wake = dispatcher.clone();
        ui.window
            .on_event(timeline_box, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerLeave) {
                    leave_q
                        .borrow_mut()
                        .push(OverviewUiAction::TimelineLeave(address));
                    leave_wake.wake();
                }
                Propagation::Continue
            });
    }

    Some(MountedTimelineSlot {
        container: timeline_box,
        canvas: canvas_node,
        tooltip_slot,
        hover_card,
    })
}

fn mount_metric_column(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    value: SmolStr,
    value_color: ui::color::Color,
) -> NodeId {
    let col = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(2.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let mut lbl_style = ui
        .theme
        .text_style(TextRole::Meta, ui.theme.palette.text_muted);
    lbl_style.wrap = TextWrap::NoWrap;
    lbl_style.overflow = TextOverflow::Ellipsis;
    lbl_style.max_lines = Some(1);
    ui.mount_text_styled(
        col,
        label,
        lbl_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );

    let mut val_style = ui.theme.text_style(TextRole::Numeric, value_color);
    val_style.wrap = TextWrap::NoWrap;
    val_style.overflow = TextOverflow::Ellipsis;
    val_style.max_lines = Some(1);
    ui.mount_text_styled(
        col,
        value,
        val_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );
    col
}

struct PositionedLabel {
    text: SmolStr,
    color: ui::color::Color,
    x: f32,
    y: f32,
    width: f32,
    align: TextAlign,
}

fn mount_positioned_label(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: PositionedLabel,
) -> NodeId {
    let mut style = ui.theme.text_style(TextRole::Meta, label.color);
    style.align = label.align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    ui.mount_text_styled(
        parent,
        label.text,
        style,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(label.x), px(label.y))
            .width(px(label.width)),
    )
}
