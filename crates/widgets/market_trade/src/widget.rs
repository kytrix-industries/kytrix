use std::{cell::RefCell, rc::Rc};

use market_model::{
    CapabilityId, CatalogReader, InstrumentSelection, MarketDataSource, MarketError, TradeSide,
    venues_supporting,
};
use time::UtcOffset;
use ui_core::{math::px, style::LayoutStyle, tree::NodeId};
use ui_kit::{
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
    },
    kit::icon::IconName,
};
use widget::{prelude::*, status::clear_children};

use crate::{
    config::MarketTradeTabConfig,
    format::{
        ListingDisplayMetadata, amount_column_label, empty_trades_notice, format_trade_amount,
        format_trade_price, format_trade_time, market_unloaded_notice, price_column_label,
        select_instrument_notice, time_column_label,
    },
    model::{TradeInsertOutcome, TradeStore},
    stream::{MarketTradeError, TradeStreamEvent, spawn_trade_stream},
};

const DEFAULT_VIEWPORT_HEIGHT_PX: f32 = 480.0;
const GRID_HEADER_HEIGHT_PX: f32 = 25.0;
const CHANNEL_CAPACITY: usize = 512;

#[derive(Clone, Debug)]
pub struct MarketTradeWarm {
    pub selection: InstrumentSelection,
    pub(crate) store: TradeStore,
    pub(crate) metadata: Option<ListingDisplayMetadata>,
    pub(crate) scroll_y: f32,
    pub(crate) loaded_once: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActivePhase {
    NoSelectionUnloaded,
    NoSelectionReady,
    MarketUnloaded,
    Connecting,
    LoadingHistory,
    Ready,
    Empty,
    Failed(MarketTradeError),
}

pub struct MarketTradeWidget {
    body_slot: NodeId,
    streams: StreamScope<()>,
    channel: WidgetChannel<TradeStreamEvent>,
    active_selection: Option<InstrumentSelection>,
    store: TradeStore,
    metadata: Option<ListingDisplayMetadata>,
    phase: ActivePhase,
    loaded_once: bool,
    scroll_y: f32,
    viewport_height: f32,
    pending_scroll_delta: Rc<RefCell<f32>>,
    host_catalog_generation: u64,
    reader_catalog_generation: u64,
    last_time_zone: UtcOffset,
}

impl MarketTradeWidget {
    fn sync_tab_status(
        &self,
        tab: &mut TabSlot<MarketTradeTabConfig, MarketTradeWarm>,
        lang: &LanguageState,
    ) {
        let has_rows = !self.store.is_empty();
        let (status, has_content) = match &self.phase {
            ActivePhase::NoSelectionUnloaded => (
                WidgetStatusState::Waiting(market_unloaded_notice(lang)),
                false,
            ),
            ActivePhase::NoSelectionReady => (
                WidgetStatusState::Waiting(select_instrument_notice(lang)),
                false,
            ),
            ActivePhase::MarketUnloaded => (
                WidgetStatusState::Waiting(market_unloaded_notice(lang)),
                has_rows,
            ),
            ActivePhase::Connecting => {
                if has_rows {
                    (WidgetStatusState::Ready, true)
                } else {
                    (WidgetStatusState::Connecting, false)
                }
            }
            ActivePhase::LoadingHistory => {
                if has_rows {
                    (WidgetStatusState::Ready, true)
                } else {
                    (WidgetStatusState::Loading, false)
                }
            }
            ActivePhase::Ready => (WidgetStatusState::Ready, true),
            ActivePhase::Empty => (WidgetStatusState::Waiting(empty_trades_notice()), false),
            ActivePhase::Failed(error) => (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_rows,
            ),
        };
        tab.status = status;
        tab.has_content = has_content;
    }

    fn start_active_selection(
        &mut self,
        tab: &mut TabSlot<MarketTradeTabConfig, MarketTradeWarm>,
        ctx: &mut WidgetContext<'_>,
        keep_existing_store: bool,
    ) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        *self.pending_scroll_delta.borrow_mut() = 0.0;
        self.host_catalog_generation = ctx.host.catalog.generation();
        self.reader_catalog_generation = current_reader_generation(ctx);
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        if !keep_existing_store {
            self.store.clear();
            self.metadata = None;
            self.scroll_y = 0.0;
            self.loaded_once = false;
            clear_children(&mut ctx.ui, self.body_slot);
        }

        let Some(selection) = tab.selection.clone() else {
            self.active_selection = None;
            let loaded = ctx
                .host
                .service::<dyn CatalogReader>()
                .is_some_and(|catalog| any_supported_venue_loaded(catalog.as_ref()));
            self.phase = if loaded {
                ActivePhase::NoSelectionReady
            } else {
                ActivePhase::NoSelectionUnloaded
            };
            self.sync_tab_status(tab, &ctx.host.language);
            return;
        };

        self.active_selection = Some(selection.clone());

        if !keep_existing_store
            && let Some(warm) = tab.warm.take()
            && warm.selection == selection
        {
            self.store = warm.store;
            self.metadata = warm.metadata;
            self.scroll_y = warm.scroll_y;
            self.loaded_once = warm.loaded_once;
            if !self.store.is_empty() {
                self.render_grid(ctx, None);
            }
        }

        let (Some(catalog), Some(source)) = (
            ctx.host.service::<dyn CatalogReader>(),
            ctx.host.service::<dyn MarketDataSource>(),
        ) else {
            self.phase = ActivePhase::MarketUnloaded;
            self.sync_tab_status(tab, &ctx.host.language);
            return;
        };

        let snapshot = catalog.snapshot();
        if snapshot.scope(&selection.listing.route).is_none() {
            self.phase = ActivePhase::MarketUnloaded;
            self.sync_tab_status(tab, &ctx.host.language);
            return;
        }

        match snapshot.get(&selection.listing) {
            Some(listing_info)
                if listing_info
                    .capabilities
                    .contains(CapabilityId::MarketTrade) =>
            {
                self.metadata = Some(ListingDisplayMetadata::from_listing(listing_info));
                if !self.store.is_empty() {
                    self.render_grid(ctx, None);
                }
                self.phase = ActivePhase::Connecting;
                let sender = self.channel.sender();
                spawn_trade_stream(&mut self.streams, source, selection, sender);
            }
            Some(_) => {
                self.phase = ActivePhase::Failed(MarketTradeError::Market(
                    MarketError::UnsupportedCapability {
                        route: selection.listing.route,
                        capability: CapabilityId::MarketTrade,
                    },
                ));
            }
            None => {
                self.phase = ActivePhase::Failed(MarketTradeError::Market(
                    MarketError::ListingNotFound(selection.listing),
                ));
            }
        }

        self.sync_tab_status(tab, &ctx.host.language);
    }

    fn measured_viewport_height(&self, ctx: &WidgetContext<'_>) -> f32 {
        let row_h = ctx.ui.theme.density.row_height.value().max(1.0);
        ctx.ui
            .window
            .tree
            .geometry(self.body_slot)
            .map(|geom| geom.world_rect.size.height.value())
            .filter(|h| *h > GRID_HEADER_HEIGHT_PX + row_h)
            .map(|h| (h - GRID_HEADER_HEIGHT_PX).max(row_h))
            .unwrap_or(self.viewport_height)
    }

    fn build_grid_model(&mut self, ctx: &WidgetContext<'_>) -> DataGridModel {
        let row_h = ctx.ui.theme.density.row_height;
        let viewport_h = self.measured_viewport_height(ctx);
        self.viewport_height = viewport_h;
        let mut model = DataGridModel::uniform(self.store.len(), row_h, px(viewport_h));
        model.scroll_to(px(self.scroll_y));
        self.scroll_y = model.scroll_y.value();
        model
    }

    fn render_grid(&mut self, ctx: &mut WidgetContext<'_>, flash_top_side: Option<TradeSide>) {
        clear_children(&mut ctx.ui, self.body_slot);
        if self.store.is_empty() {
            return;
        }

        let model = self.build_grid_model(ctx);
        let lang = &ctx.host.language;
        let columns = vec![
            GridColumn::new(
                "price",
                price_column_label(self.metadata.as_ref(), lang),
                1.1,
            )
            .numeric(),
            GridColumn::new(
                "amount",
                amount_column_label(self.metadata.as_ref(), lang),
                1.0,
            )
            .numeric(),
            GridColumn::new("time", time_column_label(lang), 0.9).numeric(),
        ];
        let grid = DataGrid::new(columns);

        let pending_scroll = Rc::clone(&self.pending_scroll_delta);
        let dispatcher = ctx.host.dispatcher.clone();
        let on_scroll = Rc::new(RefCell::new(move |delta_y: f32| {
            *pending_scroll.borrow_mut() += delta_y;
            dispatcher.wake();
        }));

        let precision = self.metadata.as_ref().map(|meta| meta.precision);
        let offset = ctx.host.current_time_zone(ctx.reactive);
        self.last_time_zone = offset;
        let store = &self.store;

        let (grid_root, range, mounted_rows) = grid.on_scroll(Some(on_scroll)).mount_virtual_with(
            &mut ctx.ui,
            self.body_slot,
            &model,
            |_| DataGridRowKind::Cells,
            |ui, cell, row_idx, col_idx, _| {
                let Some(trade) = store.get_newest_first(row_idx) else {
                    return;
                };
                match col_idx {
                    0 => {
                        let text = format_trade_price(trade, precision);
                        let color = ui.theme.market_color(trade.side == TradeSide::Buy);
                        NumericText::raw(text)
                            .color(color)
                            .mount(ui, cell, LayoutStyle::default());
                    }
                    1 => {
                        let text = format_trade_amount(trade, precision);
                        NumericText::raw(text)
                            .color(ui.theme.palette.text_primary)
                            .mount(ui, cell, LayoutStyle::default());
                    }
                    _ => {
                        let text = format_trade_time(trade.timestamp, offset);
                        NumericText::raw(text)
                            .color(ui.theme.palette.text_secondary)
                            .mount(ui, cell, LayoutStyle::default());
                    }
                }
            },
        );

        ctx.ui.set_a11y(
            grid_root,
            accesskit::Role::Grid,
            ctx.text("widget.market_trade.table"),
            None,
        );

        if let Some(side) = flash_top_side
            && range.start == 0
            && !ctx.ui.theme.config.reduce_motion
            && let Some(&top_row) = mounted_rows.first()
        {
            ctx.ui.trigger_tick_flash(top_row, side == TradeSide::Buy);
        }
    }
}

impl InstrumentTabWidget for MarketTradeWidget {
    type TabConfig = MarketTradeTabConfig;
    type TabWarm = MarketTradeWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.market_trade"),
        "widget.names.market_trade",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.market_trade")
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::MarketTrade,
    )));

    fn mount_view(body_slot: NodeId, _toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        Self {
            body_slot,
            streams: StreamScope::new(ctx.host.runtime.clone()),
            channel: WidgetChannel::new(CHANNEL_CAPACITY, ctx.host.dispatcher.clone()),
            active_selection: None,
            store: TradeStore::new(),
            metadata: None,
            phase: ActivePhase::NoSelectionReady,
            loaded_once: false,
            scroll_y: 0.0,
            viewport_height: DEFAULT_VIEWPORT_HEIGHT_PX,
            pending_scroll_delta: Rc::new(RefCell::new(0.0)),
            host_catalog_generation: ctx.host.catalog.generation(),
            reader_catalog_generation: current_reader_generation(ctx),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
        }
    }

    fn accepts_instrument(&self, selection: &InstrumentSelection, ctx: &WidgetContext<'_>) -> bool {
        let Some(spec) = Self::DESCRIPTOR.instrument_role.capability_spec() else {
            return false;
        };
        if !spec.accepts_venue(selection.listing.route.venue) {
            return false;
        }
        if let Some(catalog) = ctx.host.service::<dyn CatalogReader>()
            && let Some(scope) = catalog.snapshot().scope(&selection.listing.route)
        {
            return scope.capabilities.contains(CapabilityId::MarketTrade);
        }
        venues_supporting(CapabilityId::MarketTrade).contains(&selection.listing.route.venue)
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.start_active_selection(tab, ctx, false);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        *self.pending_scroll_delta.borrow_mut() = 0.0;

        if let Some(selection) = self.active_selection.take()
            && tab.selection.as_ref() == Some(&selection)
            && (!self.store.is_empty() || self.metadata.is_some() || self.loaded_once)
        {
            tab.warm = Some(MarketTradeWarm {
                selection,
                store: std::mem::take(&mut self.store),
                metadata: self.metadata.take(),
                scroll_y: self.scroll_y,
                loaded_once: self.loaded_once,
            });
        } else {
            self.store.clear();
            self.metadata = None;
        }

        self.loaded_once = false;
        self.scroll_y = 0.0;
        clear_children(&mut ctx.ui, self.body_slot);
    }

    fn poll_async(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let current_host_gen = ctx.host.catalog.generation();
        let current_reader_gen = current_reader_generation(ctx);
        if current_host_gen != self.host_catalog_generation
            || current_reader_gen != self.reader_catalog_generation
        {
            let should_restart = matches!(
                self.phase,
                ActivePhase::NoSelectionUnloaded
                    | ActivePhase::NoSelectionReady
                    | ActivePhase::MarketUnloaded
                    | ActivePhase::Failed(_)
            );
            self.host_catalog_generation = current_host_gen;
            self.reader_catalog_generation = current_reader_gen;
            if should_restart {
                let keep = !self.store.is_empty();
                self.start_active_selection(active_tab, ctx, keep);
                return;
            }
        }

        let mut needs_render = false;
        let mut flash_top_side: Option<TradeSide> = None;

        let scroll_delta = std::mem::replace(&mut *self.pending_scroll_delta.borrow_mut(), 0.0);
        if scroll_delta.abs() > 1e-3 && !self.store.is_empty() {
            let prev_scroll = self.scroll_y;
            let row_h = ctx.ui.theme.density.row_height;
            let viewport_h = self.measured_viewport_height(ctx);
            self.viewport_height = viewport_h;
            let mut model = DataGridModel::uniform(self.store.len(), row_h, px(viewport_h));
            model.scroll_to(px(self.scroll_y + scroll_delta));
            self.scroll_y = model.scroll_y.value();
            if (self.scroll_y - prev_scroll).abs() > 1e-3 {
                needs_render = true;
            }
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            if !self.store.is_empty() {
                needs_render = true;
            }
        }

        let measured_viewport = self.measured_viewport_height(ctx);
        if (measured_viewport - self.viewport_height).abs() > 1.0 && !self.store.is_empty() {
            self.viewport_height = measured_viewport;
            needs_render = true;
        }

        let events = self.channel.drain_events();
        if !events.is_empty() && self.active_selection.is_some() {
            for event in events {
                match event {
                    TradeStreamEvent::LoadingHistory => {
                        if !matches!(self.phase, ActivePhase::Ready) {
                            self.phase = ActivePhase::LoadingHistory;
                        }
                    }
                    TradeStreamEvent::HistoryLoaded { history, buffered } => {
                        self.store.replace_with_history_and_live(history, buffered);
                        self.loaded_once = true;
                        if self.store.is_empty() {
                            self.phase = ActivePhase::Empty;
                            clear_children(&mut ctx.ui, self.body_slot);
                        } else {
                            self.phase = ActivePhase::Ready;
                            needs_render = true;
                        }
                    }
                    TradeStreamEvent::LiveTrade(trade) => match self.store.insert_live(trade) {
                        TradeInsertOutcome::InsertedTop(side) => {
                            self.loaded_once = true;
                            self.phase = ActivePhase::Ready;
                            flash_top_side = Some(side);
                            needs_render = true;
                        }
                        TradeInsertOutcome::Inserted | TradeInsertOutcome::Updated => {
                            self.loaded_once = true;
                            self.phase = ActivePhase::Ready;
                            needs_render = true;
                        }
                        TradeInsertOutcome::DroppedOlder | TradeInsertOutcome::Ignored => {}
                    },
                    TradeStreamEvent::Failed(error) => {
                        self.phase = if error.is_market_unloaded() {
                            ActivePhase::MarketUnloaded
                        } else {
                            ActivePhase::Failed(error)
                        };
                    }
                }
            }
        }

        self.sync_tab_status(active_tab, &ctx.host.language);
        if needs_render && !self.store.is_empty() {
            self.render_grid(ctx, flash_top_side);
        }
    }

    fn retry_active(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let keep = !self.store.is_empty();
        self.start_active_selection(active_tab, ctx, keep);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.sync_tab_status(active_tab, &ctx.host.language);
        ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        if !self.store.is_empty() {
            self.render_grid(ctx, None);
        }
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        self.active_selection = None;
        self.store.clear();
        self.metadata = None;
        clear_children(&mut ctx.ui, self.body_slot);
    }
}

fn current_reader_generation(ctx: &WidgetContext<'_>) -> u64 {
    ctx.host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation())
}

fn any_supported_venue_loaded(catalog: &dyn CatalogReader) -> bool {
    catalog
        .snapshot()
        .scopes()
        .iter()
        .any(|scope| scope.capabilities.contains(CapabilityId::MarketTrade))
}
