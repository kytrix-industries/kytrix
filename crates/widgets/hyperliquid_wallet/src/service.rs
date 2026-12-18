use std::{collections::VecDeque, sync::Arc};

use ahash::AHashSet;
use data_core::{
    address::EvmAddress,
    decimal::Decimal,
    stream::{DataStream, StreamEvent, StreamState},
    time::UnixMillis,
};
use futures::future::try_join_all;
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
        HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::VenueRoute,
};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::{
    model::{
        AccountSummary, DetailData, DetailSnapshot, DetailTab, DisplayPrecision, SpotSnapshot,
        TimelineSnapshot, WalletError, WalletOverviewSnapshot, WalletRouteKinds,
        hyperliquid_wallet_routes, now_millis, sort_and_limit_fills,
        sort_and_limit_historical_orders, sort_and_limit_ledger, sort_and_limit_open_orders,
    },
    timeline::WINDOW_MILLIS,
};

const LEDGER_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const MAX_REBASE_INCREMENT_EVENTS: usize = 4_096;
const MAX_APPLIED_INCREMENT_IDS: usize = 4_096;
const MAX_TIMELINE_FILLS: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WalletStreamKey {
    Overview(EvmAddress),
    Detail { address: EvmAddress, tab: DetailTab },
}

#[derive(Clone, Debug)]
pub enum WalletServiceEvent {
    OverviewSnapshot {
        address: EvmAddress,
        generation: u64,
        snapshot: Arc<WalletOverviewSnapshot>,
        live_update: bool,
    },
    TimelineSnapshot {
        address: EvmAddress,
        generation: u64,
        snapshot: Arc<TimelineSnapshot>,
    },
    OverviewFailed {
        address: EvmAddress,
        generation: u64,
        error: WalletError,
    },
    DetailSnapshot {
        address: EvmAddress,
        tab: DetailTab,
        generation: u64,
        snapshot: Arc<DetailSnapshot>,
    },
    DetailFailed {
        address: EvmAddress,
        tab: DetailTab,
        generation: u64,
        error: WalletError,
    },
}

pub struct HyperliquidWalletService {
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    channel: WidgetChannel<WalletServiceEvent>,
    scope: StreamScope<WalletStreamKey>,
}

impl HyperliquidWalletService {
    pub fn new(
        catalog: Arc<dyn CatalogReader>,
        wallet: Arc<dyn HyperliquidWalletSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(512, dispatcher);
        let scope = StreamScope::new(runtime);
        Self {
            catalog,
            wallet,
            channel,
            scope,
        }
    }

    pub fn start_overview(&mut self, address: EvmAddress, generation: u64) {
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let sender = self.channel.sender();
        let key = WalletStreamKey::Overview(address);
        self.scope
            .start_or_replace(key, move |_epoch, cancel| async move {
                run_overview_stream(catalog, wallet, address, generation, sender, cancel).await;
            });
    }

    pub fn stop_wallet(&mut self, address: EvmAddress) {
        self.scope.stop(&WalletStreamKey::Overview(address));
        for tab in DetailTab::ALL {
            self.scope.stop(&WalletStreamKey::Detail { address, tab });
        }
    }

    pub fn start_detail(&mut self, address: EvmAddress, tab: DetailTab, generation: u64) {
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let sender = self.channel.sender();
        let key = WalletStreamKey::Detail { address, tab };
        self.scope
            .start_or_replace(key, move |_epoch, cancel| async move {
                run_detail_stream(catalog, wallet, address, tab, generation, sender, cancel).await;
            });
    }

    pub fn stop_all_details(&mut self, addresses: &[EvmAddress]) {
        for &address in addresses {
            for tab in DetailTab::ALL {
                self.scope.stop(&WalletStreamKey::Detail { address, tab });
            }
        }
    }

    pub fn drain_events(&mut self) -> Vec<WalletServiceEvent> {
        self.channel.drain_events()
    }

    pub fn stop_all(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }
}

struct WalletSubscriptions {
    fills: DataStream<HyperliquidWalletUpdate>,
    ledger: DataStream<HyperliquidWalletUpdate>,
    fast_contexts: DataStream<HyperliquidWalletUpdate>,
}

impl WalletSubscriptions {
    async fn recv(&mut self) -> Result<HyperliquidWalletUpdate, WalletError> {
        loop {
            let item = tokio::select! {
                ev = self.fills.recv() => ev,
                ev = self.ledger.recv() => ev,
                ev = self.fast_contexts.recv() => ev,
            };
            match item {
                Some(StreamEvent::Item(update)) => return Ok(update),
                Some(StreamEvent::Status(StreamState::Closed(_))) | None => {
                    return Err(WalletError::SubscriptionClosed);
                }
                Some(StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
            }
        }
    }
}

struct OverviewState {
    spot: HyperliquidSpotState,
    perpetual: HyperliquidPerpetualState,
    pairs: Vec<HyperliquidSpotPair>,
    contexts: Vec<HyperliquidAssetContext>,
    applied_ids: AppliedIncrementIds,
    fills_snapshot_received: bool,
    timeline_window_start: i64,
    timeline_window_end: i64,
    timeline_fills: Vec<HyperliquidUserFill>,
}

impl OverviewState {
    fn summary(&self, precision: &DisplayPrecision) -> AccountSummary {
        AccountSummary::from_states(
            &self.spot,
            &self.perpetual,
            &self.pairs,
            &self.contexts,
            precision,
        )
    }

    fn timeline_snapshot(&self) -> TimelineSnapshot {
        TimelineSnapshot {
            window_start: self.timeline_window_start,
            window_end: self.timeline_window_end,
            fills: self.timeline_fills.clone().into(),
        }
    }

    fn record_baseline_increments(
        &mut self,
        fills: &[HyperliquidUserFill],
        ledger: &[HyperliquidLedgerEvent],
    ) {
        for fill in fills {
            self.applied_ids.insert(AppliedIncrementId::from_fill(fill));
        }
        for event in ledger {
            self.applied_ids
                .insert(AppliedIncrementId::from_ledger(event));
        }
    }

    fn merge_timeline_fill(&mut self, fill: &HyperliquidUserFill) -> bool {
        if self.timeline_fills.iter().any(|existing| {
            existing.tid == fill.tid
                && existing.timestamp == fill.timestamp
                && existing.listing == fill.listing
        }) {
            return false;
        }
        let ts = fill.timestamp.as_i64();
        if ts > self.timeline_window_end {
            self.timeline_window_end = ts;
            self.timeline_window_start = self.timeline_window_end.saturating_sub(WINDOW_MILLIS);
        }
        if ts < self.timeline_window_start {
            return false;
        }
        self.timeline_fills.push(fill.clone());
        self.timeline_fills.retain(|f| {
            let fts = f.timestamp.as_i64();
            fts >= self.timeline_window_start && fts <= self.timeline_window_end
        });
        if self.timeline_fills.len() > MAX_TIMELINE_FILLS {
            self.timeline_fills
                .sort_unstable_by_key(|f| std::cmp::Reverse(f.timestamp));
            self.timeline_fills.truncate(MAX_TIMELINE_FILLS);
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AppliedIncrementId {
    Fill {
        address: EvmAddress,
        listing: ListingKey,
        timestamp: UnixMillis,
        trade_id: u64,
    },
    Ledger {
        address: EvmAddress,
        hash: SmolStr,
        kind: SmolStr,
        timestamp: UnixMillis,
    },
}

impl AppliedIncrementId {
    fn from_fill(fill: &HyperliquidUserFill) -> Self {
        Self::Fill {
            address: fill.address,
            listing: fill.listing.clone(),
            timestamp: fill.timestamp,
            trade_id: fill.tid,
        }
    }

    fn from_ledger(event: &HyperliquidLedgerEvent) -> Self {
        Self::Ledger {
            address: event.address,
            hash: event.hash.clone(),
            kind: event.kind.clone(),
            timestamp: event.timestamp,
        }
    }
}

struct AppliedIncrementIds {
    ids: AHashSet<AppliedIncrementId>,
    order: VecDeque<AppliedIncrementId>,
}

impl Default for AppliedIncrementIds {
    fn default() -> Self {
        Self {
            ids: AHashSet::with_capacity(MAX_APPLIED_INCREMENT_IDS),
            order: VecDeque::with_capacity(MAX_APPLIED_INCREMENT_IDS),
        }
    }
}

impl AppliedIncrementIds {
    fn insert(&mut self, id: AppliedIncrementId) -> bool {
        if self.ids.contains(&id) {
            return false;
        }
        if self.order.len() == MAX_APPLIED_INCREMENT_IDS
            && let Some(evicted) = self.order.pop_front()
        {
            self.ids.remove(&evicted);
        }
        self.ids.insert(id.clone());
        self.order.push_back(id);
        true
    }
}

#[derive(Default)]
struct RebaseUpdateBuffer {
    account_updates: VecDeque<HyperliquidWalletUpdate>,
    account_event_count: usize,
    latest_fast_contexts: Option<Vec<HyperliquidAssetContext>>,
    rebase_requested: bool,
}

impl RebaseUpdateBuffer {
    fn push(&mut self, update: HyperliquidWalletUpdate) -> Result<(), WalletError> {
        if matches!(
            &update,
            HyperliquidWalletUpdate::UserFills {
                is_snapshot: true,
                ..
            }
        ) {
            self.rebase_requested = true;
        }
        let count = match &update {
            HyperliquidWalletUpdate::UserFills { fills, .. } => fills.len(),
            HyperliquidWalletUpdate::UserLedger { events, .. } => events.len(),
            HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
                self.latest_fast_contexts = Some(contexts.clone());
                return Ok(());
            }
        };
        if count == 0 {
            return Ok(());
        }
        let next_count = self.account_event_count.checked_add(count).ok_or(
            WalletError::SubscriptionBufferFull {
                operation: "rebase Hyperliquid wallet updates",
                capacity: MAX_REBASE_INCREMENT_EVENTS,
            },
        )?;
        if next_count > MAX_REBASE_INCREMENT_EVENTS {
            return Err(WalletError::SubscriptionBufferFull {
                operation: "rebase Hyperliquid wallet updates",
                capacity: MAX_REBASE_INCREMENT_EVENTS,
            });
        }
        self.account_event_count = next_count;
        self.account_updates.push_back(update);
        Ok(())
    }

    fn replay(self, state: &mut OverviewState) -> Result<(bool, bool), WalletError> {
        let mut timeline_changed = false;
        for update in self.account_updates {
            timeline_changed |= apply_update(update, state)?;
        }
        if let Some(contexts) = self.latest_fast_contexts {
            state.contexts = contexts;
        }
        Ok((self.rebase_requested, timeline_changed))
    }
}

async fn run_overview_stream(
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    address: EvmAddress,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    if let Err(error) = run_overview_inner(
        catalog.as_ref(),
        wallet.as_ref(),
        address,
        generation,
        &sender,
        &cancel,
    )
    .await
        && !cancel.is_cancelled()
    {
        let _ = sender
            .send_event(WalletServiceEvent::OverviewFailed {
                address,
                generation,
                error,
            })
            .await;
    }
}

async fn run_overview_inner(
    catalog: &dyn CatalogReader,
    wallet: &dyn HyperliquidWalletSource,
    address: EvmAddress,
    generation: u64,
    sender: &ChannelSender<WalletServiceEvent>,
    cancel: &CancellationToken,
) -> Result<(), WalletError> {
    let routes = hyperliquid_wallet_routes(catalog);
    if routes.is_empty() {
        return Err(WalletError::Codec {
            operation: "resolve loaded Hyperliquid wallet routes",
        });
    }
    let snapshot = catalog.snapshot();
    let kinds = WalletRouteKinds::of(&snapshot, &routes);
    let precision = DisplayPrecision::from_snapshot(&snapshot, &routes)?;
    let now = now_millis().ok_or(WalletError::Codec {
        operation: "read Hyperliquid wallet time",
    })?;
    let ledger_start = now
        .checked_sub(LEDGER_WINDOW_MS)
        .ok_or(WalletError::Codec {
            operation: "calculate Hyperliquid ledger window",
        })?;
    let timeline_start = now.checked_sub(WINDOW_MILLIS).ok_or(WalletError::Codec {
        operation: "calculate Hyperliquid timeline window",
    })?;
    let now_ts = UnixMillis::new(now.max(0)).unwrap_or(UnixMillis::ZERO);
    let ledger_start_ts = UnixMillis::new(ledger_start.max(0)).unwrap_or(UnixMillis::ZERO);
    let timeline_start_ts = UnixMillis::new(timeline_start.max(0)).unwrap_or(UnixMillis::ZERO);

    let sub_fut = async {
        tokio::try_join!(
            async {
                wallet
                    .subscribe_user_fills(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_user_ledger(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_fast_contexts(routes.clone())
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };
    let baseline_fut = async {
        tokio::try_join!(
            read_spot_state(wallet, spot_route(&kinds, &routes), address),
            read_perpetual_states(wallet, kinds.perpetual(), address),
            read_spot_pairs(wallet, kinds.spot()),
            async {
                wallet
                    .user_fills(routes.clone(), address, false)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_fills_by_time(routes.clone(), address, timeline_start_ts, now_ts)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_ledger(routes.clone(), address, ledger_start_ts)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };

    let (
        (fills_sub, ledger_sub, fast_sub),
        (spot, perpetual, pairs, fills_hist, mut timeline_fills, ledger_hist),
    ) = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        result = async { tokio::try_join!(sub_fut, baseline_fut) } => result?,
    };

    if timeline_fills.len() > MAX_TIMELINE_FILLS {
        timeline_fills.sort_unstable_by_key(|f| std::cmp::Reverse(f.timestamp));
        timeline_fills.truncate(MAX_TIMELINE_FILLS);
    }

    let mut state = OverviewState {
        spot,
        perpetual,
        pairs,
        contexts: Vec::new(),
        applied_ids: AppliedIncrementIds::default(),
        fills_snapshot_received: false,
        timeline_window_start: timeline_start,
        timeline_window_end: now,
        timeline_fills,
    };
    state.record_baseline_increments(&fills_hist, &ledger_hist);

    let overview_snap = Arc::new(WalletOverviewSnapshot {
        summary: state.summary(&precision),
        precision: precision.clone(),
    });
    let timeline_snap = Arc::new(state.timeline_snapshot());

    if sender
        .send_event(WalletServiceEvent::OverviewSnapshot {
            address,
            generation,
            snapshot: overview_snap,
            live_update: false,
        })
        .await
        .is_err()
    {
        return Ok(());
    }
    if sender
        .send_event(WalletServiceEvent::TimelineSnapshot {
            address,
            generation,
            snapshot: timeline_snap,
        })
        .await
        .is_err()
    {
        return Ok(());
    }

    let mut subscriptions = WalletSubscriptions {
        fills: fills_sub,
        ledger: ledger_sub,
        fast_contexts: fast_sub,
    };

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            update = subscriptions.recv() => {
                let update = update?;
                let is_reconnect_snapshot = matches!(
                    &update,
                    HyperliquidWalletUpdate::UserFills { is_snapshot: true, .. }
                );
                let should_rebase = is_reconnect_snapshot && state.fills_snapshot_received;
                state.fills_snapshot_received |= is_reconnect_snapshot;
                let mut timeline_changed = apply_update(update, &mut state)?;
                if should_rebase {
                    let mut rebase_again = true;
                    while rebase_again {
                        let (again, rebased_timeline) = rebase_overview(
                            wallet,
                            address,
                            &routes,
                            &kinds,
                            &mut state,
                            &mut subscriptions,
                            cancel,
                        )
                        .await?;
                        rebase_again = again;
                        timeline_changed |= rebased_timeline;
                    }
                }
                let next_overview = Arc::new(WalletOverviewSnapshot {
                    summary: state.summary(&precision),
                    precision: precision.clone(),
                });
                if sender
                    .send_event(WalletServiceEvent::OverviewSnapshot {
                        address,
                        generation,
                        snapshot: next_overview,
                        live_update: true,
                    })
                    .await
                    .is_err()
                {
                    return Ok(());
                }
                if timeline_changed {
                    let next_timeline = Arc::new(state.timeline_snapshot());
                    if sender
                        .send_event(WalletServiceEvent::TimelineSnapshot {
                            address,
                            generation,
                            snapshot: next_timeline,
                        })
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                }
            }
        }
    }
}

async fn rebase_overview(
    wallet: &dyn HyperliquidWalletSource,
    address: EvmAddress,
    routes: &[VenueRoute],
    kinds: &WalletRouteKinds,
    state: &mut OverviewState,
    subscriptions: &mut WalletSubscriptions,
    cancel: &CancellationToken,
) -> Result<(bool, bool), WalletError> {
    state.contexts.clear();
    let now = now_millis().ok_or(WalletError::Codec {
        operation: "read Hyperliquid wallet time",
    })?;
    let timeline_start = now.saturating_sub(WINDOW_MILLIS);
    let now_ts = UnixMillis::new(now.max(0)).unwrap_or(UnixMillis::ZERO);
    let timeline_start_ts = UnixMillis::new(timeline_start.max(0)).unwrap_or(UnixMillis::ZERO);
    let baseline = async {
        tokio::try_join!(
            read_spot_state(wallet, spot_route(kinds, routes), address),
            read_perpetual_states(wallet, kinds.perpetual(), address),
            async {
                wallet
                    .user_fills_by_time(routes.to_vec(), address, timeline_start_ts, now_ts)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };
    tokio::pin!(baseline);
    let mut queued = RebaseUpdateBuffer::default();
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok((false, false)),
            result = &mut baseline => {
                let (spot, perpetual, mut fills) = result?;
                state.spot = spot;
                state.perpetual = perpetual;
                if fills.len() > MAX_TIMELINE_FILLS {
                    fills.sort_unstable_by_key(|f| std::cmp::Reverse(f.timestamp));
                    fills.truncate(MAX_TIMELINE_FILLS);
                }
                state.timeline_window_start = timeline_start;
                state.timeline_window_end = now;
                state.timeline_fills = fills;
                let (again, _) = queued.replay(state)?;
                return Ok((again, true));
            }
            update = subscriptions.recv() => queued.push(update?)?,
        }
    }
}

fn apply_update(
    update: HyperliquidWalletUpdate,
    state: &mut OverviewState,
) -> Result<bool, WalletError> {
    match update {
        HyperliquidWalletUpdate::UserFills { is_snapshot, fills } => {
            let mut timeline_changed = false;
            for fill in fills {
                let first_observation = state
                    .applied_ids
                    .insert(AppliedIncrementId::from_fill(&fill));
                if !is_snapshot && first_observation {
                    apply_perpetual_fill(&mut state.perpetual, &fill)?;
                    timeline_changed |= state.merge_timeline_fill(&fill);
                } else if is_snapshot {
                    timeline_changed |= state.merge_timeline_fill(&fill);
                }
            }
            Ok(timeline_changed)
        }
        HyperliquidWalletUpdate::UserLedger {
            is_snapshot,
            events,
        } => {
            for event in events {
                let first_observation = state
                    .applied_ids
                    .insert(AppliedIncrementId::from_ledger(&event));
                if !is_snapshot && first_observation {
                    apply_spot_ledger(&mut state.spot, &event)?;
                }
            }
            Ok(false)
        }
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            state.contexts = contexts;
            Ok(false)
        }
    }
}

pub fn apply_perpetual_fill(
    state: &mut HyperliquidPerpetualState,
    fill: &HyperliquidUserFill,
) -> Result<(), WalletError> {
    if fill.liquidation {
        return Ok(());
    }
    let delta = match fill.side {
        TradeSide::Buy => fill.quantity.abs(),
        TradeSide::Sell => -fill.quantity.abs(),
    };
    let start = fill.start_position;
    let end = start.checked_add(delta).ok_or(WalletError::Codec {
        operation: "apply Hyperliquid perpetual fill",
    })?;
    let index = state
        .positions
        .iter()
        .position(|pos| pos.listing == fill.listing);
    if end.is_zero() {
        if let Some(idx) = index {
            state.positions.remove(idx);
        }
        return Ok(());
    }
    let side = if end.is_sign_negative() {
        PositionSide::Short
    } else {
        PositionSide::Long
    };
    let mut position = index
        .and_then(|idx| state.positions.get(idx).cloned())
        .unwrap_or_else(|| HyperliquidPerpetualPosition {
            listing: fill.listing.clone(),
            size: start.abs(),
            side,
            entry_price: None,
            mark_price: Some(fill.price),
            liquidation_price: None,
            position_value: None,
            unrealized_pnl: Decimal::ZERO,
            margin: None,
            funding_since_open: Decimal::ZERO,
        });

    position.size = end.abs();
    position.side = side;
    if position.mark_price.is_none() {
        position.mark_price = Some(fill.price);
    }

    let same_direction = !start.is_zero() && start.is_sign_negative() == end.is_sign_negative();
    if !same_direction {
        position.entry_price = Some(fill.price);
    } else if start.abs() < end.abs() {
        let added = fill.quantity.abs();
        let existing = start.abs();
        if let Some(old_entry) = position.entry_price {
            let weighted = existing
                .checked_mul(old_entry)
                .and_then(|val| {
                    added
                        .checked_mul(fill.price)
                        .and_then(|next| val.checked_add(next))
                })
                .and_then(|val| val.checked_div(end.abs()))
                .ok_or(WalletError::Codec {
                    operation: "calculate Hyperliquid perpetual entry price",
                })?;
            position.entry_price = Some(weighted);
        } else {
            position.entry_price = Some(fill.price);
        }
    }

    if let Some(idx) = index {
        state.positions[idx] = position;
    } else {
        state.positions.push(position);
    }
    state
        .positions
        .sort_unstable_by(|left, right| left.listing.cmp(&right.listing));
    Ok(())
}

pub fn apply_spot_ledger(
    state: &mut HyperliquidSpotState,
    event: &HyperliquidLedgerEvent,
) -> Result<(), WalletError> {
    if !matches!(
        event.kind.as_str(),
        "deposit" | "withdraw" | "internalTransfer" | "subAccountTransfer" | "accountClassTransfer"
    ) {
        return Ok(());
    }
    let (Some(asset), Some(amount), Some(direction)) =
        (event.asset.clone(), event.amount, event.transfer_direction)
    else {
        return Ok(());
    };
    let delta = match direction {
        HyperliquidTransferDirection::Incoming => amount,
        HyperliquidTransferDirection::Outgoing => -amount,
    };
    if let Some(balance) = state.balances.iter_mut().find(|b| b.asset == asset) {
        balance.total = balance.total.checked_add(delta).ok_or(WalletError::Codec {
            operation: "apply Hyperliquid spot ledger",
        })?;
    } else {
        state.balances.push(HyperliquidSpotBalance {
            asset,
            total: delta,
            hold: Decimal::ZERO,
        });
    }
    state
        .balances
        .sort_unstable_by(|left, right| left.asset.cmp(&right.asset));
    Ok(())
}

async fn run_detail_stream(
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    address: EvmAddress,
    tab: DetailTab,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    let routes = hyperliquid_wallet_routes(catalog.as_ref());
    if routes.is_empty() {
        if !cancel.is_cancelled() {
            let _ = sender
                .send_event(WalletServiceEvent::DetailFailed {
                    address,
                    tab,
                    generation,
                    error: WalletError::Codec {
                        operation: "resolve loaded Hyperliquid wallet routes",
                    },
                })
                .await;
        }
        return;
    }

    if matches!(tab, DetailTab::Spot | DetailTab::Perpetual) {
        let fetched = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            result = async {
                tokio::try_join!(
                    async {
                        wallet
                            .subscribe_fast_contexts(routes.clone())
                            .await
                            .map_err(WalletError::Market)
                    },
                    fetch_detail_snapshot(catalog.as_ref(), wallet.as_ref(), address, &routes, tab),
                )
            } => result,
        };
        let (mut fast_sub, mut snapshot) = match fetched {
            Ok(pair) => pair,
            Err(error) => {
                if !cancel.is_cancelled() {
                    let _ = sender
                        .send_event(WalletServiceEvent::DetailFailed {
                            address,
                            tab,
                            generation,
                            error,
                        })
                        .await;
                }
                return;
            }
        };
        if sender
            .send_event(WalletServiceEvent::DetailSnapshot {
                address,
                tab,
                generation,
                snapshot: Arc::new(snapshot.clone()),
            })
            .await
            .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                update = fast_sub.recv() => match update {
                    Some(StreamEvent::Item(HyperliquidWalletUpdate::FastAssetContexts { contexts })) => {
                        if snapshot.apply_contexts(&contexts).is_ok()
                            && sender
                                .send_event(WalletServiceEvent::DetailSnapshot {
                                    address,
                                    tab,
                                    generation,
                                    snapshot: Arc::new(snapshot.clone()),
                                })
                                .await
                                .is_err()
                        {
                            return;
                        }
                    }
                    Some(StreamEvent::Item(_) | StreamEvent::GapDetected) => {}
                    Some(StreamEvent::Status(StreamState::Closed(_))) | None => return,
                    Some(StreamEvent::Status(_)) => {}
                },
            }
        }
    }

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = fetch_detail_snapshot(catalog.as_ref(), wallet.as_ref(), address, &routes, tab) => res,
    };
    match result {
        Ok(snapshot) => {
            let _ = sender
                .send_event(WalletServiceEvent::DetailSnapshot {
                    address,
                    tab,
                    generation,
                    snapshot: Arc::new(snapshot),
                })
                .await;
        }
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = sender
                    .send_event(WalletServiceEvent::DetailFailed {
                        address,
                        tab,
                        generation,
                        error,
                    })
                    .await;
            }
        }
    }
}

async fn fetch_detail_snapshot(
    catalog: &dyn CatalogReader,
    wallet: &dyn HyperliquidWalletSource,
    address: EvmAddress,
    routes: &[VenueRoute],
    tab: DetailTab,
) -> Result<DetailSnapshot, WalletError> {
    let snapshot = catalog.snapshot();
    match tab {
        DetailTab::Spot => {
            let kinds = WalletRouteKinds::of(&snapshot, routes);
            let (state, pairs) = tokio::try_join!(
                read_spot_state(wallet, spot_route(&kinds, routes), address),
                read_spot_pairs(wallet, kinds.spot()),
            )?;
            let precision = DisplayPrecision::from_snapshot(&snapshot, routes)?;
            let spot = SpotSnapshot::new(state, pairs, Vec::new(), &precision)?;
            DetailSnapshot::new(DetailData::Spot(spot), precision)
        }
        DetailTab::Perpetual => {
            let kinds = WalletRouteKinds::of(&snapshot, routes);
            let precision = DisplayPrecision::from_snapshot(&snapshot, routes)?;
            let state = read_perpetual_states(wallet, kinds.perpetual(), address).await?;
            DetailSnapshot::new(DetailData::Perpetual(state), precision)
        }
        DetailTab::OpenOrders => {
            let kinds = WalletRouteKinds::of(&snapshot, routes);
            let precision = DisplayPrecision::from_snapshot(&snapshot, routes)?;
            let orders = read_open_orders(wallet, kinds.perpetual(), address).await?;
            DetailSnapshot::new(
                DetailData::OpenOrders(sort_and_limit_open_orders(orders)),
                precision,
            )
        }
        DetailTab::Trades => {
            let precision = DisplayPrecision::from_snapshot(&snapshot, routes)?;
            let fills = wallet
                .user_fills(routes.to_vec(), address, true)
                .await
                .map_err(WalletError::Market)?;
            DetailSnapshot::new(DetailData::Trades(sort_and_limit_fills(fills)), precision)
        }
        DetailTab::HistoricalOrders => {
            let precision = DisplayPrecision::from_snapshot(&snapshot, routes)?;
            let orders = wallet
                .historical_orders(routes.to_vec(), address)
                .await
                .map_err(WalletError::Market)?;
            DetailSnapshot::new(
                DetailData::HistoricalOrders(sort_and_limit_historical_orders(orders)),
                precision,
            )
        }
        DetailTab::Ledger => {
            let now = now_millis().ok_or(WalletError::Codec {
                operation: "read Hyperliquid wallet time",
            })?;
            let start_time = now
                .checked_sub(LEDGER_WINDOW_MS)
                .ok_or(WalletError::Codec {
                    operation: "calculate Hyperliquid ledger window",
                })?;
            let start_ts = UnixMillis::new(start_time.max(0)).unwrap_or(UnixMillis::ZERO);
            let events = wallet
                .user_ledger(routes.to_vec(), address, start_ts)
                .await
                .map_err(WalletError::Market)?;
            DetailSnapshot::new(
                DetailData::Ledger(sort_and_limit_ledger(events)),
                DisplayPrecision::money_only(),
            )
        }
    }
}

fn spot_route<'a>(kinds: &'a WalletRouteKinds, routes: &'a [VenueRoute]) -> Option<&'a VenueRoute> {
    kinds.spot().first().or_else(|| routes.first())
}

async fn read_spot_state(
    wallet: &dyn HyperliquidWalletSource,
    route: Option<&VenueRoute>,
    address: EvmAddress,
) -> Result<HyperliquidSpotState, WalletError> {
    let Some(route) = route else {
        return Err(WalletError::Codec {
            operation: "resolve Hyperliquid spot wallet route",
        });
    };
    wallet
        .spot_state(route.clone(), address)
        .await
        .map_err(WalletError::Market)
}

async fn read_perpetual_states(
    wallet: &dyn HyperliquidWalletSource,
    routes: &[VenueRoute],
    address: EvmAddress,
) -> Result<HyperliquidPerpetualState, WalletError> {
    let states = try_join_all(routes.iter().cloned().map(|route| async move {
        wallet
            .perpetual_state(route.clone(), address)
            .await
            .map_err(|source| WalletError::DexRead { route, source })
    }))
    .await?;
    let positions = states
        .into_iter()
        .flat_map(|state| state.positions)
        .collect();
    Ok(HyperliquidPerpetualState { positions })
}

async fn read_spot_pairs(
    wallet: &dyn HyperliquidWalletSource,
    routes: &[VenueRoute],
) -> Result<Vec<HyperliquidSpotPair>, WalletError> {
    let pairs = try_join_all(routes.iter().cloned().map(|route| async move {
        wallet
            .spot_pairs(route.clone())
            .await
            .map_err(|source| WalletError::DexRead { route, source })
    }))
    .await?;
    Ok(pairs.into_iter().flatten().collect())
}

async fn read_open_orders(
    wallet: &dyn HyperliquidWalletSource,
    routes: &[VenueRoute],
    address: EvmAddress,
) -> Result<Vec<HyperliquidOpenOrder>, WalletError> {
    let orders = try_join_all(routes.iter().cloned().map(|route| async move {
        wallet
            .open_orders(route.clone(), address)
            .await
            .map_err(|source| WalletError::DexRead { route, source })
    }))
    .await?;
    Ok(orders.into_iter().flatten().collect())
}
