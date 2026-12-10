use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use data_core::{Decimal, LocalizedError as _};
use i18n::t;
use market_model::{
    CapabilityId, CatalogReader, InstrumentSelection, MarketDataSource, MarketError,
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    layout::LayoutStore,
    math::{LogicalEdges, LogicalRect, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    text::TextAlign,
    tree::NodeId,
};
use ui_kit::prelude::*;
use widget::prelude::*;

use crate::{
    book::{
        GroupedBookSnapshot, ListingDisplayMeta, OrderBookEngine, OrderBookWarm, QuantityUnitLabel,
        TickDirection, format_step_label,
    },
    config::{OrderBookTabConfig, PRICE_MULTIPLIERS},
    sync::{OrderBookError, SyncEvent, resolve_listing_meta, run_order_book_stream},
};

const HEADER_HEIGHT_PX: f32 = 24.0;
const MID_BAR_HEIGHT_PX: f32 = 34.0;
const IMBALANCE_BAR_HEIGHT_PX: f32 = 28.0;
const FIXED_BODY_CHROME_PX: f32 =
    HEADER_HEIGHT_PX + MID_BAR_HEIGHT_PX + IMBALANCE_BAR_HEIGHT_PX + 2.0;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const PRICE_SELECT_WIDTH_PX: f32 = 108.0;
const WINDOW_SELECT_WIDTH_PX: f32 = 88.0;
const NARROW_PRICE_SELECT_WIDTH_PX: f32 = 72.0;
const NARROW_WINDOW_SELECT_WIDTH_PX: f32 = 78.0;
const NARROW_VIEWPORT_BREAKPOINT_PX: f32 = 520.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenSelect {
    PriceGrouping,
    WindowSize,
}

#[derive(Clone, Copy, Debug)]
enum ToolbarAction {
    TogglePriceGrouping,
    SelectPriceMultiplier(usize),
    ToggleWindowSize,
    SelectWindowSize(usize),
}

#[derive(Clone, Copy, Debug)]
enum ScrollAction {
    Asks(f32),
    Bids(f32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WaitingKind {
    SelectInstrument,
    MarketUnloaded { venue: SmolStr, scope: SmolStr },
    NoData,
}

pub struct OrderBookWidget {
    toolbar_slot: NodeId,
    body_root: NodeId,
    header_row: NodeId,
    divider_top: NodeId,
    asks_slot: NodeId,
    mid_bar: NodeId,
    bids_slot: NodeId,
    divider_bottom: NodeId,
    imbalance_bar: NodeId,
    channel: WidgetChannel<SyncEvent>,
    streams: StreamScope<()>,
    book: OrderBookEngine,
    active_meta: Option<ListingDisplayMeta>,
    displayed: Option<GroupedBookSnapshot>,
    warm_fallback: Option<OrderBookWarm>,
    live_synced: bool,
    prev_ask_sizes: AHashMap<Decimal, Decimal>,
    prev_bid_sizes: AHashMap<Decimal, Decimal>,
    asks_scroll_offset: usize,
    bids_scroll_offset: usize,
    last_viewport: LogicalSize,
    last_asks_cap: usize,
    last_bids_cap: usize,
    seen_host_catalog_gen: u64,
    seen_reader_catalog_gen: u64,
    waiting_kind: Option<WaitingKind>,
    last_error: Option<OrderBookError>,
    sanitized_dirty: Cell<bool>,
    pending_config_dirty: bool,
    open_select: Option<OpenSelect>,
    active_popup: Option<(NodeId, PopupId)>,
    price_trigger: Option<NodeId>,
    window_trigger: Option<NodeId>,
    toolbar_actions: Rc<RefCell<Vec<ToolbarAction>>>,
    scroll_actions: Rc<RefCell<Vec<ScrollAction>>>,
}

impl InstrumentTabWidget for OrderBookWidget {
    type TabConfig = OrderBookTabConfig;
    type TabWarm = OrderBookWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.order_book"),
        "widget.names.order_book",
        WidgetCategory::Market,
        IconName::Layers,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.order_book")
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::OrderBook,
    )))
    .with_min_size(260.0, 220.0);

    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let divider_color = ctx.ui.theme.palette.divider;
        let sunken_bg = ctx.ui.theme.palette.content;
        let body_bg = ctx.ui.theme.palette.glass_panel;

        let body_root = ctx.ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_background(body_bg),
        );
        ctx.ui.set_a11y(
            body_root,
            accesskit::Role::Table,
            ctx.text("widget.order_book.book"),
            None,
        );

        let header_row = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(HEADER_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let divider_top = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let asks_slot = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .justify_end()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            asks_slot,
            accesskit::Role::List,
            SmolStr::new_static("Asks"),
            None,
        );

        let mid_bar = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(MID_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(sunken_bg)
                .with_border(px(1.0), divider_color),
        );
        ctx.ui.set_a11y(
            mid_bar,
            accesskit::Role::Status,
            SmolStr::new_static("Mid price"),
            None,
        );

        let bids_slot = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            bids_slot,
            accesskit::Role::List,
            SmolStr::new_static("Bids"),
            None,
        );

        let divider_bottom = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let imbalance_bar = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(IMBALANCE_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            imbalance_bar,
            accesskit::Role::Meter,
            SmolStr::new_static("Order book imbalance"),
            None,
        );

        let scroll_actions = Rc::new(RefCell::new(Vec::with_capacity(8)));
        let asks_q = Rc::clone(&scroll_actions);
        ctx.ui
            .window
            .interaction
            .on_event(asks_slot, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    asks_q.borrow_mut().push(ScrollAction::Asks(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        let bids_q = Rc::clone(&scroll_actions);
        ctx.ui
            .window
            .interaction
            .on_event(bids_slot, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    bids_q.borrow_mut().push(ScrollAction::Bids(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            toolbar_slot,
            body_root,
            header_row,
            divider_top,
            asks_slot,
            mid_bar,
            bids_slot,
            divider_bottom,
            imbalance_bar,
            channel: WidgetChannel::new(256, ctx.host.dispatcher.clone()),
            streams: StreamScope::new(ctx.host.runtime.clone()),
            book: OrderBookEngine::new(),
            active_meta: None,
            displayed: None,
            warm_fallback: None,
            live_synced: false,
            prev_ask_sizes: AHashMap::with_capacity(64),
            prev_bid_sizes: AHashMap::with_capacity(64),
            asks_scroll_offset: 0,
            bids_scroll_offset: 0,
            last_viewport: ctx.ui.window.viewport,
            last_asks_cap: 0,
            last_bids_cap: 0,
            seen_host_catalog_gen: ctx.host.catalog.generation(),
            seen_reader_catalog_gen: current_reader_generation(ctx),
            waiting_kind: None,
            last_error: None,
            sanitized_dirty: Cell::new(false),
            pending_config_dirty: false,
            open_select: None,
            active_popup: None,
            price_trigger: None,
            window_trigger: None,
            toolbar_actions: Rc::new(RefCell::new(Vec::with_capacity(4))),
            scroll_actions,
        }
    }

    fn accepts_instrument(&self, selection: &InstrumentSelection, ctx: &WidgetContext<'_>) -> bool {
        let Some(spec) = Self::DESCRIPTOR.instrument_role.capability_spec() else {
            return false;
        };
        if !spec.accepts_venue(selection.listing.route.venue) {
            return false;
        }
        if let Some(catalog) = ctx.host.service::<dyn CatalogReader>() {
            if matches!(
                catalog.order_book_depth(&selection.listing.route),
                Err(MarketError::UnsupportedCapability { .. })
            ) {
                return false;
            }
            if let Some(scope) = catalog.snapshot().scope(&selection.listing.route) {
                return scope.capabilities.contains(CapabilityId::OrderBook);
            }
        }
        true
    }

    fn sanitize_tab_config(
        &self,
        selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        ctx: &WidgetContext<'_>,
    ) {
        let route_depth = ctx
            .host
            .service::<dyn CatalogReader>()
            .and_then(|c| c.order_book_depth(&selection.listing.route).ok());
        if config.normalize(route_depth) {
            self.sanitized_dirty.set(true);
        }
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
        self.toolbar_actions.borrow_mut().clear();
        self.scroll_actions.borrow_mut().clear();
        self.book.clear();
        self.active_meta = None;
        self.displayed = None;
        self.warm_fallback = None;
        self.live_synced = false;
        self.prev_ask_sizes.clear();
        self.prev_bid_sizes.clear();
        self.asks_scroll_offset = 0;
        self.bids_scroll_offset = 0;
        self.waiting_kind = None;
        self.last_error = None;
        self.seen_host_catalog_gen = ctx.host.catalog.generation();
        self.seen_reader_catalog_gen = current_reader_generation(ctx);

        let mut config_changed = self.sanitized_dirty.replace(false);

        let Some(selection) = tab.selection.clone() else {
            if tab.config.normalize(None) {
                config_changed = true;
            }
            if config_changed {
                ctx.mark_config_dirty();
                self.pending_config_dirty = true;
            }
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.render_toolbar(tab, ctx);
            self.clear_ladder_dom(&mut ctx.ui);
            return;
        };

        if let Some(warm) = tab.warm.take() {
            if tab.config.normalize(Some(warm.meta.route_depth)) {
                config_changed = true;
            }
            self.snapshot_prev_sizes(&warm.grouped);
            self.active_meta = Some(warm.meta.clone());
            self.displayed = Some(warm.grouped.clone());
            self.warm_fallback = Some(warm);
        }

        let (Some(catalog), Some(source)) = (
            ctx.host.service::<dyn CatalogReader>(),
            ctx.host.service::<dyn MarketDataSource>(),
        ) else {
            if tab
                .config
                .normalize(self.active_meta.as_ref().map(|m| m.route_depth))
            {
                config_changed = true;
            }
            if config_changed {
                ctx.mark_config_dirty();
                self.pending_config_dirty = true;
            }
            let err = OrderBookError::Market(MarketError::ServiceClosed);
            self.set_error(tab, err, ctx);
            self.render_toolbar(tab, ctx);
            self.render_body(tab, ctx, false, None);
            return;
        };

        match resolve_listing_meta(catalog.as_ref(), &selection) {
            Ok(meta) => {
                if tab.config.normalize(Some(meta.route_depth)) {
                    config_changed = true;
                }
                if config_changed {
                    ctx.mark_config_dirty();
                    self.pending_config_dirty = true;
                }
                let route_depth = meta.route_depth;
                self.active_meta = Some(meta);

                if let Some(displayed) = &self.displayed {
                    if displayed.is_empty {
                        self.set_waiting(tab, WaitingKind::NoData, ctx);
                    } else {
                        self.waiting_kind = None;
                        self.last_error = None;
                        tab.status = WidgetStatusState::Ready;
                        tab.has_content = true;
                        ctx.set_status(tab.status.clone(), tab.has_content);
                    }
                } else {
                    tab.status = WidgetStatusState::Connecting;
                    tab.has_content = false;
                    ctx.set_status(tab.status.clone(), tab.has_content);
                }

                self.render_toolbar(tab, ctx);
                self.render_body(tab, ctx, false, None);

                let sender = self.channel.sender();
                let listing = selection.listing;
                self.streams.start_or_replace((), move |_epoch, cancel| {
                    run_order_book_stream(source, listing, route_depth, cancel, sender)
                });
            }
            Err(err) => {
                if tab
                    .config
                    .normalize(self.active_meta.as_ref().map(|m| m.route_depth))
                {
                    config_changed = true;
                }
                if config_changed {
                    ctx.mark_config_dirty();
                    self.pending_config_dirty = true;
                }
                match err {
                    OrderBookError::MarketUnloaded { venue, scope } => {
                        self.set_waiting(tab, WaitingKind::MarketUnloaded { venue, scope }, ctx);
                    }
                    other => {
                        self.set_error(tab, other, ctx);
                    }
                }
                self.render_toolbar(tab, ctx);
                self.render_body(tab, ctx, false, None);
            }
        }
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
        self.toolbar_actions.borrow_mut().clear();
        self.scroll_actions.borrow_mut().clear();

        if self.live_synced
            && let (Some(grouped), Some(meta)) = (self.displayed.clone(), self.active_meta.clone())
        {
            tab.warm = Some(OrderBookWarm { grouped, meta });
        } else if let Some(warm) = self.warm_fallback.take() {
            tab.warm = Some(warm);
        }
    }

    fn poll_async(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }
        self.reconcile_external_popup_dismiss(active_tab, ctx);

        let host_gen = ctx.host.catalog.generation();
        let reader_gen = current_reader_generation(ctx);
        if host_gen != self.seen_host_catalog_gen || reader_gen != self.seen_reader_catalog_gen {
            self.seen_host_catalog_gen = host_gen;
            self.seen_reader_catalog_gen = reader_gen;
            if matches!(self.waiting_kind, Some(WaitingKind::MarketUnloaded { .. }))
                && active_tab.selection.is_some()
            {
                self.activate_tab(active_tab, ctx);
                return;
            }
        }

        let mut toolbar_dirty = false;
        let mut regroup_dirty = false;
        let actions: Vec<ToolbarAction> = self.toolbar_actions.borrow_mut().drain(..).collect();
        for action in actions {
            match action {
                ToolbarAction::TogglePriceGrouping => {
                    self.open_select = match self.open_select {
                        Some(OpenSelect::PriceGrouping) => None,
                        _ => Some(OpenSelect::PriceGrouping),
                    };
                    toolbar_dirty = true;
                }
                ToolbarAction::SelectPriceMultiplier(idx) => {
                    if let Some(&multiplier) = PRICE_MULTIPLIERS.get(idx)
                        && active_tab.config.price_multiplier != multiplier
                    {
                        active_tab.config.price_multiplier = multiplier;
                        ctx.mark_config_dirty();
                        self.asks_scroll_offset = 0;
                        self.bids_scroll_offset = 0;
                        regroup_dirty = true;
                    }
                    self.open_select = None;
                    toolbar_dirty = true;
                }
                ToolbarAction::ToggleWindowSize => {
                    self.open_select = match self.open_select {
                        Some(OpenSelect::WindowSize) => None,
                        _ => Some(OpenSelect::WindowSize),
                    };
                    toolbar_dirty = true;
                }
                ToolbarAction::SelectWindowSize(idx) => {
                    let route_depth = self.active_meta.as_ref().map(|m| m.route_depth);
                    let allowed = OrderBookTabConfig::allowed_window_sizes(route_depth);
                    if let Some(&size) = allowed.get(idx)
                        && active_tab.config.window_size != size
                    {
                        active_tab.config.window_size = size;
                        ctx.mark_config_dirty();
                        self.asks_scroll_offset = 0;
                        self.bids_scroll_offset = 0;
                        regroup_dirty = true;
                    }
                    self.open_select = None;
                    toolbar_dirty = true;
                }
            }
        }

        let events = self.channel.drain_events();
        let mut data_changed = false;
        let mut live_delta_flash = false;
        let mut mid_tick: Option<TickDirection> = None;

        for event in events {
            match event {
                SyncEvent::Synced { snapshot, buffered } => {
                    let tick = self.book.apply_synced(&snapshot, &buffered);
                    if self.live_synced
                        && let Some(t) = tick
                    {
                        mid_tick = Some(t);
                    }
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.last_error = None;
                    data_changed = true;
                }
                SyncEvent::Delta(update) => {
                    let (_, tick) = self.book.apply_update(&update);
                    if let Some(t) = tick {
                        mid_tick = Some(t);
                    }
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.last_error = None;
                    data_changed = true;
                    live_delta_flash = true;
                }
                SyncEvent::Error(err) => {
                    match err {
                        OrderBookError::MarketUnloaded { venue, scope } => {
                            self.set_waiting(
                                active_tab,
                                WaitingKind::MarketUnloaded { venue, scope },
                                ctx,
                            );
                        }
                        other => {
                            self.set_error(active_tab, other, ctx);
                        }
                    }
                    self.render_body(active_tab, ctx, false, None);
                }
            }
        }

        if data_changed || regroup_dirty {
            if self.live_synced
                && let Some(meta) = &self.active_meta
            {
                let grouped = self.book.group(
                    meta.precision,
                    active_tab.config.price_multiplier,
                    active_tab.config.window_size,
                );
                let is_empty = grouped.is_empty;
                self.displayed = Some(grouped);
                if is_empty {
                    self.set_waiting(active_tab, WaitingKind::NoData, ctx);
                } else {
                    self.waiting_kind = None;
                    self.last_error = None;
                    active_tab.status = WidgetStatusState::Ready;
                    active_tab.has_content = true;
                    ctx.set_status(active_tab.status.clone(), active_tab.has_content);
                }
                self.render_body(active_tab, ctx, live_delta_flash, mid_tick);
            } else if regroup_dirty {
                self.render_body(active_tab, ctx, false, None);
            }
        }

        let scroll_events: Vec<ScrollAction> = self.scroll_actions.borrow_mut().drain(..).collect();
        if !scroll_events.is_empty() && active_tab.has_content {
            let (asks_cap, bids_cap) = self.compute_side_capacities(active_tab, &ctx.ui);
            let row_h = ctx.ui.theme.density.row_height.value().max(16.0);
            let mut scrolled = false;
            if let Some(snapshot) = &self.displayed {
                let max_asks = snapshot.asks.len().saturating_sub(asks_cap);
                let max_bids = snapshot.bids.len().saturating_sub(bids_cap);
                for action in scroll_events {
                    match action {
                        ScrollAction::Asks(delta_y) => {
                            let step = ((delta_y.abs() / row_h).round() as usize).max(1);
                            let next = if delta_y < 0.0 {
                                self.asks_scroll_offset.saturating_add(step).min(max_asks)
                            } else if delta_y > 0.0 {
                                self.asks_scroll_offset.saturating_sub(step)
                            } else {
                                self.asks_scroll_offset
                            };
                            if next != self.asks_scroll_offset {
                                self.asks_scroll_offset = next;
                                scrolled = true;
                            }
                        }
                        ScrollAction::Bids(delta_y) => {
                            let step = ((delta_y.abs() / row_h).round() as usize).max(1);
                            let next = if delta_y > 0.0 {
                                self.bids_scroll_offset.saturating_add(step).min(max_bids)
                            } else if delta_y < 0.0 {
                                self.bids_scroll_offset.saturating_sub(step)
                            } else {
                                self.bids_scroll_offset
                            };
                            if next != self.bids_scroll_offset {
                                self.bids_scroll_offset = next;
                                scrolled = true;
                            }
                        }
                    }
                }
            }
            if scrolled {
                self.render_body(active_tab, ctx, false, None);
            }
        }

        let viewport = ctx.ui.window.viewport;
        let viewport_changed = viewport != self.last_viewport;
        let was_narrow = self.last_viewport.width.value() < NARROW_VIEWPORT_BREAKPOINT_PX;
        let is_narrow = viewport.width.value() < NARROW_VIEWPORT_BREAKPOINT_PX;
        if was_narrow != is_narrow {
            toolbar_dirty = true;
        }
        let (asks_cap, bids_cap) = self.compute_side_capacities(active_tab, &ctx.ui);
        if active_tab.has_content
            && (viewport_changed
                || asks_cap != self.last_asks_cap
                || bids_cap != self.last_bids_cap)
        {
            self.last_viewport = viewport;
            self.render_body(active_tab, ctx, false, None);
        } else {
            self.last_viewport = viewport;
        }

        if toolbar_dirty {
            self.render_toolbar(active_tab, ctx);
        }
    }

    fn retry_active(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.activate_tab(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(kind) = self.waiting_kind.clone() {
            self.set_waiting(active_tab, kind, ctx);
        } else if let Some(err) = self.last_error.clone() {
            self.set_error(active_tab, err, ctx);
        }
        ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.render_toolbar(active_tab, ctx);
        self.render_body(active_tab, ctx, false, None);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
    }
}

impl OrderBookWidget {
    fn close_active_popup(&mut self, ui: &mut UiContext<'_>) {
        if let Some((node, pid)) = self.active_popup.take() {
            ui.window.interaction.popups.close(pid);
            remove_node_and_clear_layout(ui, node);
        }
    }

    fn reconcile_external_popup_dismiss(
        &mut self,
        tab: &TabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let Some((node, pid)) = self.active_popup else {
            return;
        };
        let still_open = ctx
            .ui
            .window
            .interaction
            .popups
            .top()
            .is_some_and(|entry| entry.id == pid);
        if !still_open {
            self.active_popup = None;
            self.open_select = None;
            remove_node_and_clear_layout(&mut ctx.ui, node);
            self.render_toolbar(tab, ctx);
        }
    }

    fn set_waiting(
        &mut self,
        tab: &mut TabSlot<OrderBookTabConfig, OrderBookWarm>,
        kind: WaitingKind,
        ctx: &mut WidgetContext<'_>,
    ) {
        let notice = match &kind {
            WaitingKind::SelectInstrument => {
                let desc = strip_html_tags(&ctx.text("widget.order_book.select_instrument_prompt"));
                NoticeSpec::new(LocalizedText::key("widget.order_book.select_instrument"))
                    .with_description(LocalizedText::literal(desc))
                    .with_icon(Some(IconName::Layers))
            }
            WaitingKind::MarketUnloaded { venue, scope } => {
                let desc = t!(
                    ctx.host.language.translate(),
                    "error.market_participants.venue_not_loaded",
                    venue = venue,
                    scope = scope
                );
                NoticeSpec::new(LocalizedText::key("common.market_participants"))
                    .with_description(LocalizedText::literal(desc))
                    .with_icon(Some(IconName::Info))
            }
            WaitingKind::NoData => NoticeSpec::new(LocalizedText::key("common.no_data"))
                .with_icon(Some(IconName::Layers)),
        };
        self.waiting_kind = Some(kind);
        self.last_error = None;
        tab.status = WidgetStatusState::Waiting(notice);
        tab.has_content = false;
        ctx.set_status(tab.status.clone(), tab.has_content);
        invalidate_layout(&mut ctx.ui);
    }

    fn set_error(
        &mut self,
        tab: &mut TabSlot<OrderBookTabConfig, OrderBookWarm>,
        error: OrderBookError,
        ctx: &mut WidgetContext<'_>,
    ) {
        let lang = &ctx.host.language;
        let tr = lang.translate();
        let message = match &error {
            OrderBookError::UnsupportedCapability => {
                LocalizedText::key("error.market.unsupported_capability")
            }
            OrderBookError::Market(market_err) => {
                let key = market_err.i18n_key();
                let rendered = match market_err {
                    MarketError::CredentialsRequired(venue) => {
                        let market = lang.text(venue.display_name_key());
                        tr.format(key, &[("market", &market)])
                    }
                    MarketError::UnsupportedCapability { route, capability } => {
                        let route_s =
                            format_smolstr!("{}:{}", route.venue.as_str(), route.scope.as_str());
                        let cap_s = format_smolstr!("{capability:?}");
                        tr.format(key, &[("capability", &cap_s), ("route", &route_s)])
                    }
                    MarketError::Network { reason, .. } => tr.format(key, &[("cause", reason)]),
                    MarketError::Protocol { reason } => tr.format(key, &[("operation", reason)]),
                    MarketError::VenueNotLoaded(_)
                    | MarketError::ListingNotFound(_)
                    | MarketError::NoOrderBook
                    | MarketError::RateLimited
                    | MarketError::Timeout
                    | MarketError::InvalidRequest { .. }
                    | MarketError::Cancelled
                    | MarketError::ServiceClosed => lang.text(key),
                };
                LocalizedText::literal(rendered)
            }
            OrderBookError::StreamClosed(reason) => LocalizedText::key(reason.i18n_key()),
            OrderBookError::SyncFailed => LocalizedText::literal(format_smolstr!("{error}")),
            OrderBookError::MarketUnloaded { venue, scope } => LocalizedText::literal(t!(
                tr,
                "error.market_participants.venue_not_loaded",
                venue = venue,
                scope = scope
            )),
        };
        let failure = FailureSpec::new(error.code(), message).retry_enabled(error.is_retryable());
        let has_existing_rows = self.displayed.as_ref().is_some_and(|d| !d.is_empty);
        self.waiting_kind = None;
        self.last_error = Some(error);
        tab.status = WidgetStatusState::Failed(failure);
        tab.has_content = has_existing_rows;
        ctx.set_status(tab.status.clone(), tab.has_content);
        invalidate_layout(&mut ctx.ui);
    }

    fn render_toolbar(
        &mut self,
        tab: &TabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let prev_price_anchor = self
            .price_trigger
            .and_then(|node| ctx.ui.window.tree.geometry(node))
            .map(|geom| geom.world_rect)
            .unwrap_or(LogicalRect::ZERO);
        let prev_window_anchor = self
            .window_trigger
            .and_then(|node| ctx.ui.window.tree.geometry(node))
            .map(|geom| geom.world_rect)
            .unwrap_or(LogicalRect::ZERO);

        self.close_active_popup(&mut ctx.ui);
        clear_subtree(&mut ctx.ui, self.toolbar_slot);

        let disabled = tab.selection.is_none();

        let price_options: Vec<SelectOption> = PRICE_MULTIPLIERS
            .iter()
            .map(|&mult| match &self.active_meta {
                Some(meta) => {
                    let step_text = format_step_label(meta.precision.price_tick, mult);
                    let mut option =
                        SelectOption::new(format_smolstr!("{mult}"), step_text.clone());
                    if step_text.len() <= 7 {
                        option = option.meta(format_smolstr!("{mult}x"));
                    }
                    option
                }
                None => SelectOption::new(format_smolstr!("{mult}"), format_smolstr!("{mult}x")),
            })
            .collect();
        let price_selected = PRICE_MULTIPLIERS
            .iter()
            .position(|&m| m == tab.config.price_multiplier)
            .or(Some(0));
        let price_current_label = price_selected
            .and_then(|idx| price_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("1x"));
        let price_open = matches!(self.open_select, Some(OpenSelect::PriceGrouping));

        let is_narrow = ctx.ui.window.viewport.width.value() < NARROW_VIEWPORT_BREAKPOINT_PX;
        let price_width = if is_narrow {
            NARROW_PRICE_SELECT_WIDTH_PX
        } else {
            PRICE_SELECT_WIDTH_PX
        };
        let window_width = if is_narrow {
            NARROW_WINDOW_SELECT_WIDTH_PX
        } else {
            WINDOW_SELECT_WIDTH_PX
        };

        let q_toggle_price = Rc::clone(&self.toolbar_actions);
        let q_select_price = Rc::clone(&self.toolbar_actions);
        let (price_trigger, price_popup) = Select::new(price_options, price_selected)
            .size(ControlSize::Xs)
            .width(px(price_width))
            .disabled(disabled)
            .open(price_open, prev_price_anchor)
            .mount_with(
                &mut ctx.ui,
                self.toolbar_slot,
                move || {
                    q_toggle_price
                        .borrow_mut()
                        .push(ToolbarAction::TogglePriceGrouping);
                },
                move |idx| {
                    q_select_price
                        .borrow_mut()
                        .push(ToolbarAction::SelectPriceMultiplier(idx));
                },
            );
        ctx.ui.set_a11y(
            price_trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {price_current_label}",
                ctx.text("widget.order_book.price_grouping")
            ),
            Some(price_current_label),
        );
        self.price_trigger = Some(price_trigger);

        let route_depth = self.active_meta.as_ref().map(|m| m.route_depth);
        let allowed_windows = OrderBookTabConfig::allowed_window_sizes(route_depth);
        let window_options: Vec<SelectOption> = allowed_windows
            .iter()
            .map(|&count| {
                let label = t!(
                    ctx.host.language.translate(),
                    "widget.order_book.rows",
                    count = count
                );
                SelectOption::new(format_smolstr!("{count}"), label)
            })
            .collect();
        let window_selected = allowed_windows
            .iter()
            .position(|&w| w == tab.config.window_size)
            .or(Some(0));
        let window_current_label = window_selected
            .and_then(|idx| window_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("25"));
        let window_open = matches!(self.open_select, Some(OpenSelect::WindowSize));

        let q_toggle_window = Rc::clone(&self.toolbar_actions);
        let q_select_window = Rc::clone(&self.toolbar_actions);
        let (window_trigger, window_popup) = Select::new(window_options, window_selected)
            .size(ControlSize::Xs)
            .width(px(window_width))
            .disabled(disabled)
            .open(window_open, prev_window_anchor)
            .mount_with(
                &mut ctx.ui,
                self.toolbar_slot,
                move || {
                    q_toggle_window
                        .borrow_mut()
                        .push(ToolbarAction::ToggleWindowSize);
                },
                move |idx| {
                    q_select_window
                        .borrow_mut()
                        .push(ToolbarAction::SelectWindowSize(idx));
                },
            );
        ctx.ui.set_a11y(
            window_trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {window_current_label}",
                ctx.text("widget.order_book.visible_rows")
            ),
            Some(window_current_label),
        );
        self.window_trigger = Some(window_trigger);

        self.active_popup = price_popup.or(window_popup);
        invalidate_layout(&mut ctx.ui);
    }

    fn compute_side_capacities(
        &self,
        tab: &TabSlot<OrderBookTabConfig, OrderBookWarm>,
        ui: &UiContext<'_>,
    ) -> (usize, usize) {
        let row_h = ui.theme.density.row_height.value().max(16.0);
        let viewport = ui.window.viewport;
        if viewport == self.last_viewport {
            let asks_h = ui
                .window
                .tree
                .geometry(self.asks_slot)
                .map_or(0.0, |g| g.world_rect.size.height.value());
            let bids_h = ui
                .window
                .tree
                .geometry(self.bids_slot)
                .map_or(0.0, |g| g.world_rect.size.height.value());
            if asks_h > 1.0 && bids_h > 1.0 {
                let asks_cap = ((asks_h / row_h).floor() as usize).min(tab.config.window_size);
                let bids_cap = ((bids_h / row_h).floor() as usize).min(tab.config.window_size);
                return (asks_cap, bids_cap);
            }
        }
        let banner_pad = if tab.has_content && tab.status.is_failed() {
            BANNER_ALLOWANCE_PX
        } else {
            0.0
        };
        let pane_header = ui.theme.density.header_height.value() + 1.0;
        let est_body =
            (viewport.height.value() - pane_header - FIXED_BODY_CHROME_PX - banner_pad).max(0.0);
        let side_h = (est_body * 0.5).floor();
        let cap = ((side_h / row_h).floor() as usize).min(tab.config.window_size);
        (cap, cap)
    }

    fn clear_ladder_dom(&mut self, ui: &mut UiContext<'_>) {
        clear_subtree(ui, self.header_row);
        clear_subtree(ui, self.asks_slot);
        clear_subtree(ui, self.mid_bar);
        clear_subtree(ui, self.bids_slot);
        clear_subtree(ui, self.imbalance_bar);
    }

    fn render_body(
        &mut self,
        tab: &TabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        mid_tick: Option<TickDirection>,
    ) {
        let divider_color = ctx.ui.theme.palette.divider;
        let sunken_bg = ctx.ui.theme.palette.content;
        let body_bg = ctx.ui.theme.palette.glass_panel;

        let _ = ctx.ui.window.tree.set_visual_style(
            self.body_root,
            Arc::new(VisualStyle::default().with_background(body_bg)),
        );
        let _ = ctx.ui.window.tree.set_visual_style(
            self.divider_top,
            Arc::new(VisualStyle::default().with_background(divider_color)),
        );
        let _ = ctx.ui.window.tree.set_visual_style(
            self.divider_bottom,
            Arc::new(VisualStyle::default().with_background(divider_color)),
        );
        let _ = ctx.ui.window.tree.set_visual_style(
            self.mid_bar,
            Arc::new(
                VisualStyle::default()
                    .with_background(sunken_bg)
                    .with_border(px(1.0), divider_color),
            ),
        );

        self.render_header(ctx);

        let snapshot = self.displayed.clone().unwrap_or_default();
        let (asks_cap, bids_cap) = self.compute_side_capacities(tab, &ctx.ui);
        self.last_asks_cap = asks_cap;
        self.last_bids_cap = bids_cap;

        self.asks_scroll_offset = self
            .asks_scroll_offset
            .min(snapshot.asks.len().saturating_sub(asks_cap));
        self.bids_scroll_offset = self
            .bids_scroll_offset
            .min(snapshot.bids.len().saturating_sub(bids_cap));

        clear_subtree(&mut ctx.ui, self.asks_slot);
        let asks_end = (self.asks_scroll_offset + asks_cap).min(snapshot.asks.len());
        for level in snapshot.asks[self.asks_scroll_offset..asks_end]
            .iter()
            .rev()
        {
            let mut row = DepthRow::new(
                level.price_text.clone(),
                level.amount_text.clone(),
                level.total_text.clone(),
                level.depth_ratio,
                DepthSide::Ask,
            );
            if allow_flash && self.prev_ask_sizes.get(&level.price) != Some(&level.amount) {
                row = row.flash(false);
            }
            let node = row.mount(&mut ctx.ui, self.asks_slot);
            ctx.ui.set_a11y(
                node,
                accesskit::Role::ListItem,
                format_smolstr!("Ask {} {}", level.price_text, level.amount_text),
                None,
            );
        }

        self.render_mid_bar(&snapshot, ctx, allow_flash, mid_tick);

        clear_subtree(&mut ctx.ui, self.bids_slot);
        let bids_end = (self.bids_scroll_offset + bids_cap).min(snapshot.bids.len());
        for level in &snapshot.bids[self.bids_scroll_offset..bids_end] {
            let mut row = DepthRow::new(
                level.price_text.clone(),
                level.amount_text.clone(),
                level.total_text.clone(),
                level.depth_ratio,
                DepthSide::Bid,
            );
            if allow_flash && self.prev_bid_sizes.get(&level.price) != Some(&level.amount) {
                row = row.flash(true);
            }
            let node = row.mount(&mut ctx.ui, self.bids_slot);
            ctx.ui.set_a11y(
                node,
                accesskit::Role::ListItem,
                format_smolstr!("Bid {} {}", level.price_text, level.amount_text),
                None,
            );
        }

        self.render_imbalance_bar(&snapshot, ctx);
        self.snapshot_prev_sizes(&snapshot);
        invalidate_layout(&mut ctx.ui);
    }

    fn render_header(&self, ctx: &mut WidgetContext<'_>) {
        clear_subtree(&mut ctx.ui, self.header_row);
        let lang = ctx.host.language.translate();
        let (price_label, amount_label, total_label) = match &self.active_meta {
            Some(meta) => {
                let unit_text = match &meta.amount_unit {
                    QuantityUnitLabel::Asset(code) => code.clone(),
                    QuantityUnitLabel::Contracts => ctx.text("widget.order_book.contracts_unit"),
                    QuantityUnitLabel::OutcomeTokens => {
                        ctx.text("widget.order_book.outcome_tokens_unit")
                    }
                };
                (
                    t!(
                        lang,
                        "widget.order_book.price_with_unit",
                        unit = meta.quote_label
                    ),
                    t!(lang, "widget.order_book.amount_with_unit", unit = unit_text),
                    t!(lang, "widget.order_book.total_with_unit", unit = unit_text),
                )
            }
            None => (
                ctx.text("common.price"),
                ctx.text("common.amount"),
                SmolStr::new_static("Total"),
            ),
        };

        let muted = ctx.ui.theme.palette.text_muted;
        let mut start_style = ctx.ui.theme.text_style(TextRole::Micro, muted);
        start_style.align = TextAlign::Start;
        let mut end_style = ctx.ui.theme.text_style(TextRole::Micro, muted);
        end_style.align = TextAlign::End;

        let p_node = ctx.ui.mount_text_styled(
            self.header_row,
            price_label.clone(),
            start_style,
            LayoutStyle::default().flex_grow(1.1).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(p_node, accesskit::Role::ColumnHeader, price_label, None);

        let a_node = ctx.ui.mount_text_styled(
            self.header_row,
            amount_label.clone(),
            end_style.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(a_node, accesskit::Role::ColumnHeader, amount_label, None);

        let t_node = ctx.ui.mount_text_styled(
            self.header_row,
            total_label.clone(),
            end_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(t_node, accesskit::Role::ColumnHeader, total_label, None);
    }

    fn render_mid_bar(
        &self,
        snapshot: &GroupedBookSnapshot,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        mid_tick: Option<TickDirection>,
    ) {
        clear_subtree(&mut ctx.ui, self.mid_bar);

        let (mid_color, icon_name) = match snapshot.tick_direction {
            TickDirection::Up => (ctx.ui.theme.market_color(true), IconName::ArrowUp),
            TickDirection::Down => (ctx.ui.theme.market_color(false), IconName::ArrowDown),
            TickDirection::Flat => (ctx.ui.theme.palette.text_primary, IconName::Minus),
        };

        let left = ctx.ui.mount_box(
            self.mid_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        NumericText::raw(snapshot.mid_price_text.clone())
            .role(TextRole::Heading)
            .color(mid_color)
            .align(TextAlign::Start)
            .mount(&mut ctx.ui, left, LayoutStyle::default());

        let icon_color = match snapshot.tick_direction {
            TickDirection::Flat => ctx.ui.theme.palette.text_muted,
            _ => mid_color,
        };
        Icon::new(icon_name)
            .size(px(13.0))
            .color(icon_color)
            .mount(&mut ctx.ui, left);

        let spread_label = t!(
            ctx.host.language.translate(),
            "widget.order_book.spread",
            value = snapshot.spread_text
        );
        let mut spread_style = ctx
            .ui
            .theme
            .text_style(TextRole::Meta, ctx.ui.theme.palette.text_muted);
        spread_style.tabular_nums = true;
        spread_style.align = TextAlign::End;
        ctx.ui.mount_text_styled(
            self.mid_bar,
            spread_label,
            spread_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        ctx.ui.set_a11y(
            self.mid_bar,
            accesskit::Role::Status,
            SmolStr::new_static("Mid price"),
            Some(snapshot.mid_price_text.clone()),
        );

        if allow_flash && let Some(tick) = mid_tick {
            match tick {
                TickDirection::Up => {
                    ctx.ui.trigger_tick_flash(self.mid_bar, true);
                }
                TickDirection::Down => {
                    ctx.ui.trigger_tick_flash(self.mid_bar, false);
                }
                TickDirection::Flat => {}
            }
        }
    }

    fn render_imbalance_bar(&self, snapshot: &GroupedBookSnapshot, ctx: &mut WidgetContext<'_>) {
        clear_subtree(&mut ctx.ui, self.imbalance_bar);

        let bid_text = format_smolstr!("{:.2}", snapshot.bid_ratio);
        let ask_text = format_smolstr!("{:.2}", snapshot.ask_ratio);

        NumericText::raw(bid_text.clone())
            .role(TextRole::Micro)
            .color(ctx.ui.theme.market_color(true))
            .align(TextAlign::Start)
            .mount(
                &mut ctx.ui,
                self.imbalance_bar,
                LayoutStyle::default().flex_shrink(0.0),
            );

        let bar_wrap = ctx.ui.mount_box(
            self.imbalance_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(24.0))
                .align_center(),
            VisualStyle::default(),
        );
        RatioBar::new(snapshot.bid_ratio)
            .height(px(6.0))
            .mount(&mut ctx.ui, bar_wrap);

        NumericText::raw(ask_text.clone())
            .role(TextRole::Micro)
            .color(ctx.ui.theme.market_color(false))
            .align(TextAlign::End)
            .mount(
                &mut ctx.ui,
                self.imbalance_bar,
                LayoutStyle::default().flex_shrink(0.0),
            );

        ctx.ui.set_a11y(
            self.imbalance_bar,
            accesskit::Role::Meter,
            SmolStr::new_static("Order book imbalance"),
            Some(format_smolstr!("{bid_text} / {ask_text}")),
        );
    }

    fn snapshot_prev_sizes(&mut self, snapshot: &GroupedBookSnapshot) {
        self.prev_ask_sizes.clear();
        for level in &snapshot.asks {
            self.prev_ask_sizes.insert(level.price, level.amount);
        }
        self.prev_bid_sizes.clear();
        for level in &snapshot.bids {
            self.prev_bid_sizes.insert(level.price, level.amount);
        }
    }
}

fn current_reader_generation(ctx: &WidgetContext<'_>) -> u64 {
    ctx.host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation())
}

fn invalidate_layout(ui: &mut UiContext<'_>) {
    ui.window.layout = LayoutStore::new();
    ui.window.mark_scene_dirty();
}

fn remove_node_and_clear_layout(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    let mut removed = Vec::with_capacity(8);
    while let Some(node) = stack.pop() {
        removed.push(node);
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
    ui.window.remove_node(root);
    for node in removed {
        ui.window.layout.clear_cache(node);
    }
}

fn clear_subtree(ui: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ui.window.tree.children(parent).collect();
    for child in children {
        remove_node_and_clear_layout(ui, child);
    }
    ui.window.layout.clear_cache(parent);
}

fn strip_html_tags(input: &str) -> SmolStr {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    SmolStr::new(out.trim())
}
