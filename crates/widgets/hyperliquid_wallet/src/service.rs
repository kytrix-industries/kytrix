use std::{collections::VecDeque, sync::Arc};

use ahash::AHashSet;
use futures::future::try_join_all;
use market_participants_connector::{
    account::{
        domain::{
            HyperliquidAssetContext, HyperliquidLedgerEvent, HyperliquidOpenOrder,
            HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
            HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
            HyperliquidUserFill, HyperliquidWalletUpdate,
        },
        hyperliquid::HyperliquidSubscription,
    },
    catalog::batch::CatalogEntry,
    connector::MarketParticipantsConnector,
};
use market_participants_model::{
    decimal::{Quantity, SignedQuantity},
    identifier::WalletAddress,
    listing::route::{VenueListingKey, VenueRoute},
    market::{
        account::AssetAmount,
        price::MarketPrice,
        units::{MarketQuantity, Side},
    },
};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::{
    model::{
        AccountSummary, AssetLabels, DetailData, DetailSnapshot, DetailTab, DisplayPrecision,
        SpotSnapshot, TimelineSnapshot, WalletError, WalletOverviewSnapshot, WalletRouteKinds,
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
    Overview(WalletAddress),
    Detail {
        address: WalletAddress,
        tab: DetailTab,
    },
}

#[derive(Clone, Debug)]
pub enum WalletServiceEvent {
    OverviewSnapshot {
        address: WalletAddress,
        generation: u64,
        snapshot: Arc<WalletOverviewSnapshot>,
        live_update: bool,
    },
    TimelineSnapshot {
        address: WalletAddress,
        generation: u64,
        snapshot: Arc<TimelineSnapshot>,
    },
    OverviewFailed {
        address: WalletAddress,
        generation: u64,
        error: WalletError,
    },
    DetailSnapshot {
        address: WalletAddress,
        tab: DetailTab,
        generation: u64,
        snapshot: Arc<DetailSnapshot>,
    },
    DetailFailed {
        address: WalletAddress,
        tab: DetailTab,
        generation: u64,
        error: WalletError,
    },
}

pub struct HyperliquidWalletService {
    connector: Arc<MarketParticipantsConnector>,
    channel: WidgetChannel<WalletServiceEvent>,
    scope: StreamScope<WalletStreamKey>,
}

impl HyperliquidWalletService {
    pub fn new(
        connector: Arc<MarketParticipantsConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(512, dispatcher);
        let scope = StreamScope::new(runtime);
        Self {
            connector,
            channel,
            scope,
        }
    }

    pub fn start_overview(&mut self, address: WalletAddress, generation: u64) {
        let connector = Arc::clone(&self.connector);
        let sender = self.channel.sender();
        let key = WalletStreamKey::Overview(address.clone());
        self.scope
            .start_or_replace(key, move |_epoch, cancel| async move {
                run_overview_stream(connector, address, generation, sender, cancel).await;
            });
    }

    pub fn stop_wallet(&mut self, address: &WalletAddress) {
        self.scope.stop(&WalletStreamKey::Overview(address.clone()));
        for tab in DetailTab::ALL {
            self.scope.stop(&WalletStreamKey::Detail {
                address: address.clone(),
                tab,
            });
        }
    }

    pub fn start_detail(&mut self, address: WalletAddress, tab: DetailTab, generation: u64) {
        let connector = Arc::clone(&self.connector);
        let sender = self.channel.sender();
        let key = WalletStreamKey::Detail {
            address: address.clone(),
            tab,
        };
        self.scope
            .start_or_replace(key, move |_epoch, cancel| async move {
                run_detail_stream(connector, address, tab, generation, sender, cancel).await;
            });
    }

    pub fn stop_all_details(&mut self, addresses: &[WalletAddress]) {
        for address in addresses {
            for tab in DetailTab::ALL {
                self.scope.stop(&WalletStreamKey::Detail {
                    address: address.clone(),
                    tab,
                });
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
    fills: HyperliquidSubscription,
    ledger: HyperliquidSubscription,
    fast_contexts: HyperliquidSubscription,
}

impl WalletSubscriptions {
    async fn recv(&mut self) -> Result<HyperliquidWalletUpdate, WalletError> {
        let update = tokio::select! {
            item = self.fills.recv() => item,
            item = self.ledger.recv() => item,
            item = self.fast_contexts.recv() => item,
        };
        update
            .ok_or(WalletError::SubscriptionClosed)?
            .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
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
        if fill.timestamp > self.timeline_window_end {
            self.timeline_window_end = fill.timestamp;
            self.timeline_window_start = self.timeline_window_end.saturating_sub(WINDOW_MILLIS);
        }
        if fill.timestamp < self.timeline_window_start {
            return false;
        }
        self.timeline_fills.push(fill.clone());
        self.timeline_fills.retain(|f| {
            f.timestamp >= self.timeline_window_start && f.timestamp <= self.timeline_window_end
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
        address: WalletAddress,
        listing: VenueListingKey,
        timestamp: i64,
        trade_id: u64,
    },
    Ledger {
        address: WalletAddress,
        hash: SmolStr,
        kind: SmolStr,
        timestamp: i64,
    },
}

impl AppliedIncrementId {
    fn from_fill(fill: &HyperliquidUserFill) -> Self {
        Self::Fill {
            address: fill.address.clone(),
            listing: fill.listing.clone(),
            timestamp: fill.timestamp,
            trade_id: fill.tid,
        }
    }

    fn from_ledger(event: &HyperliquidLedgerEvent) -> Self {
        Self::Ledger {
            address: event.address.clone(),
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
    connector: Arc<MarketParticipantsConnector>,
    address: WalletAddress,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    if let Err(error) = run_overview_inner(&connector, &address, generation, &sender, &cancel).await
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
    connector: &MarketParticipantsConnector,
    address: &WalletAddress,
    generation: u64,
    sender: &ChannelSender<WalletServiceEvent>,
    cancel: &CancellationToken,
) -> Result<(), WalletError> {
    let routes = hyperliquid_wallet_routes(connector);
    if routes.is_empty() {
        return Err(WalletError::Codec {
            operation: "resolve loaded Hyperliquid wallet routes",
        });
    }
    let catalogs = read_catalogs(connector, &routes)?;
    let kinds = WalletRouteKinds::of(&catalogs);
    let labels = connector.catalog().cached_display();
    let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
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

    let account = connector.account();
    let sub_fut = async {
        tokio::try_join!(
            async {
                account
                    .subscribe_hyperliquid_user_fills(&routes, address.clone())
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
            },
            async {
                account
                    .subscribe_hyperliquid_user_ledger(&routes, address.clone())
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
            },
            async {
                account
                    .subscribe_hyperliquid_fast_contexts(&routes)
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
            },
        )
    };
    let baseline_fut = async {
        tokio::try_join!(
            read_spot_state(connector, spot_route(&kinds, &routes), address),
            read_perpetual_states(connector, kinds.perpetual(), address),
            read_spot_pairs(connector, kinds.spot()),
            async {
                account
                    .hyperliquid_user_fills(&routes, address.clone(), false)
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
            },
            async {
                account
                    .hyperliquid_user_fills_by_time(&routes, address.clone(), timeline_start, now)
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
            },
            async {
                account
                    .hyperliquid_user_ledger(&routes, address.clone(), ledger_start)
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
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
            address: address.clone(),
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
            address: address.clone(),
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
                            connector,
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
                        address: address.clone(),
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
                            address: address.clone(),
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
    connector: &MarketParticipantsConnector,
    address: &WalletAddress,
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
    let account = connector.account();
    let baseline = async {
        tokio::try_join!(
            read_spot_state(connector, spot_route(kinds, routes), address),
            read_perpetual_states(connector, kinds.perpetual(), address),
            async {
                account
                    .hyperliquid_user_fills_by_time(routes, address.clone(), timeline_start, now)
                    .await
                    .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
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
    let quantity = i128::try_from(fill.quantity.value.inner()).map_err(|_| WalletError::Codec {
        operation: "apply Hyperliquid perpetual fill",
    })?;
    let delta = match fill.side {
        Side::Buy => SignedQuantity::from_inner(quantity),
        Side::Sell => {
            SignedQuantity::from_inner(quantity.checked_neg().ok_or(WalletError::Codec {
                operation: "apply Hyperliquid perpetual fill",
            })?)
        }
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
    let direction = if end.inner().is_negative() {
        market_participants_connector::account::shared::PositionDirection::Short
    } else {
        market_participants_connector::account::shared::PositionDirection::Long
    };
    let mut position = index
        .and_then(|idx| state.positions.get(idx).cloned())
        .unwrap_or_else(|| HyperliquidPerpetualPosition {
            listing: fill.listing.clone(),
            size: MarketQuantity::traded(
                Quantity::from_inner(start.inner().unsigned_abs()),
                fill.quantity.unit.clone(),
            )
            .unwrap_or_else(|_| fill.quantity.clone()),
            direction,
            entry_price: None,
            mark_price: Some(fill.price.clone()),
            liquidation_price: None,
            position_value: None,
            unrealized_pnl: AssetAmount {
                asset: fill.closed_pnl.asset.clone(),
                value: SignedQuantity::ZERO,
            },
            margin: None,
            funding_since_open: AssetAmount {
                asset: fill.fee.asset.clone(),
                value: SignedQuantity::ZERO,
            },
        });

    position.size = MarketQuantity::traded(
        Quantity::from_inner(end.inner().unsigned_abs()),
        fill.quantity.unit.clone(),
    )
    .unwrap_or_else(|_| fill.quantity.clone());
    position.direction = direction;
    if position.mark_price.is_none() {
        position.mark_price = Some(fill.price.clone());
    }

    let same_direction = !start.is_zero() && start.inner().signum() == end.inner().signum();
    if !same_direction {
        position.entry_price = Some(fill.price.clone());
    } else if start.inner().unsigned_abs() < end.inner().unsigned_abs() {
        let added = Quantity::from_inner(fill.quantity.value.inner());
        let existing = Quantity::from_inner(start.inner().unsigned_abs());
        if let Some(old_entry) = position.entry_price {
            let weighted = existing
                .checked_mul_price(old_entry.value)
                .and_then(|val| {
                    added
                        .checked_mul_price(fill.price.value)
                        .and_then(|next| val.checked_add(next))
                })
                .and_then(|val| {
                    val.checked_div_quantity(Quantity::from_inner(end.inner().unsigned_abs()))
                })
                .ok_or(WalletError::Codec {
                    operation: "calculate Hyperliquid perpetual entry price",
                })?;
            position.entry_price = Some(MarketPrice {
                value: weighted,
                quote_asset: fill.price.quote_asset.clone(),
                basis: fill.price.basis.clone(),
            });
        } else {
            position.entry_price = Some(fill.price.clone());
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
    let (Some(asset), Some(amount), Some(direction)) = (
        event.asset.clone(),
        event.amount.clone(),
        event.transfer_direction,
    ) else {
        return Ok(());
    };
    if amount.asset != asset {
        return Err(WalletError::Codec {
            operation: "apply Hyperliquid spot ledger",
        });
    }
    let delta = match direction {
        HyperliquidTransferDirection::Incoming => amount.value,
        HyperliquidTransferDirection::Outgoing => {
            amount.value.checked_neg().ok_or(WalletError::Codec {
                operation: "apply Hyperliquid spot ledger",
            })?
        }
    };
    if let Some(balance) = state.balances.iter_mut().find(|b| b.asset == asset) {
        balance.total = balance.total.checked_add(delta).ok_or(WalletError::Codec {
            operation: "apply Hyperliquid spot ledger",
        })?;
    } else {
        state.balances.push(HyperliquidSpotBalance {
            asset,
            total: delta,
            hold: SignedQuantity::ZERO,
        });
    }
    state
        .balances
        .sort_unstable_by(|left, right| left.asset.cmp(&right.asset));
    Ok(())
}

async fn run_detail_stream(
    connector: Arc<MarketParticipantsConnector>,
    address: WalletAddress,
    tab: DetailTab,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    let routes = hyperliquid_wallet_routes(&connector);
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
        let account = connector.account();
        let fetched = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            result = async {
                tokio::try_join!(
                    async {
                        account
                            .subscribe_hyperliquid_fast_contexts(&routes)
                            .await
                            .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
                    },
                    fetch_detail_snapshot(&connector, &address, &routes, tab),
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
                address: address.clone(),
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
                    Some(Ok(HyperliquidWalletUpdate::FastAssetContexts { contexts })) => {
                        if snapshot.apply_contexts(&contexts).is_ok()
                            && sender
                                .send_event(WalletServiceEvent::DetailSnapshot {
                                    address: address.clone(),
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
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        if !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WalletServiceEvent::DetailFailed {
                                    address,
                                    tab,
                                    generation,
                                    error: WalletError::Account(SmolStr::new(err.to_string())),
                                })
                                .await;
                        }
                        return;
                    }
                    None => return,
                },
            }
        }
    }

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = fetch_detail_snapshot(&connector, &address, &routes, tab) => res,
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
    connector: &MarketParticipantsConnector,
    address: &WalletAddress,
    routes: &[VenueRoute],
    tab: DetailTab,
) -> Result<DetailSnapshot, WalletError> {
    let labels = connector.catalog().cached_display();
    let account = connector.account();
    match tab {
        DetailTab::Spot => {
            let catalogs = read_catalogs(connector, routes)?;
            let kinds = WalletRouteKinds::of(&catalogs);
            let (state, pairs) = tokio::try_join!(
                read_spot_state(connector, spot_route(&kinds, routes), address),
                read_spot_pairs(connector, kinds.spot()),
            )?;
            let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
            let spot = SpotSnapshot::new(state, pairs, Vec::new(), &precision)?;
            DetailSnapshot::new(DetailData::Spot(spot), precision)
        }
        DetailTab::Perpetual => {
            let catalogs = read_catalogs(connector, routes)?;
            let kinds = WalletRouteKinds::of(&catalogs);
            let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
            let state = read_perpetual_states(connector, kinds.perpetual(), address).await?;
            DetailSnapshot::new(DetailData::Perpetual(state), precision)
        }
        DetailTab::OpenOrders => {
            let catalogs = read_catalogs(connector, routes)?;
            let kinds = WalletRouteKinds::of(&catalogs);
            let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
            let orders = read_open_orders(connector, kinds.perpetual(), address).await?;
            DetailSnapshot::new(
                DetailData::OpenOrders(sort_and_limit_open_orders(orders)),
                precision,
            )
        }
        DetailTab::Trades => {
            let catalogs = read_catalogs(connector, routes)?;
            let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
            let fills = account
                .hyperliquid_user_fills(routes, address.clone(), true)
                .await
                .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))?;
            DetailSnapshot::new(DetailData::Trades(sort_and_limit_fills(fills)), precision)
        }
        DetailTab::HistoricalOrders => {
            let catalogs = read_catalogs(connector, routes)?;
            let precision = DisplayPrecision::from_catalogs(AssetLabels::new(labels), catalogs)?;
            let orders = account
                .hyperliquid_historical_orders(routes, address.clone())
                .await
                .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))?;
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
            let events = account
                .hyperliquid_user_ledger(routes, address.clone(), start_time)
                .await
                .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))?;
            DetailSnapshot::new(
                DetailData::Ledger(sort_and_limit_ledger(events)),
                DisplayPrecision::money_only(AssetLabels::new(labels))?,
            )
        }
    }
}

type RouteCatalogs = Vec<(VenueRoute, Arc<[CatalogEntry]>)>;

fn read_catalogs(
    connector: &MarketParticipantsConnector,
    routes: &[VenueRoute],
) -> Result<RouteCatalogs, WalletError> {
    let mut catalogs = Vec::with_capacity(routes.len());
    for route in routes {
        let entries = connector
            .catalog()
            .listings(route)
            .map_err(|err| WalletError::DexRead {
                route: route.clone(),
                detail: SmolStr::new(err.to_string()),
            })?;
        catalogs.push((route.clone(), entries));
    }
    Ok(catalogs)
}

fn spot_route<'a>(kinds: &'a WalletRouteKinds, routes: &'a [VenueRoute]) -> Option<&'a VenueRoute> {
    kinds.spot().first().or_else(|| routes.first())
}

async fn read_spot_state(
    connector: &MarketParticipantsConnector,
    route: Option<&VenueRoute>,
    address: &WalletAddress,
) -> Result<HyperliquidSpotState, WalletError> {
    let Some(route) = route else {
        return Err(WalletError::Codec {
            operation: "resolve Hyperliquid spot wallet route",
        });
    };
    connector
        .account()
        .hyperliquid_spot_state(route.clone(), address.clone())
        .await
        .map_err(|err| WalletError::Account(SmolStr::new(err.to_string())))
}

async fn read_perpetual_states(
    connector: &MarketParticipantsConnector,
    routes: &[VenueRoute],
    address: &WalletAddress,
) -> Result<HyperliquidPerpetualState, WalletError> {
    let account = connector.account();
    let states = try_join_all(routes.iter().cloned().map(|route| {
        let account = account.clone();
        let address = address.clone();
        async move {
            account
                .hyperliquid_perpetual_state(route.clone(), address)
                .await
                .map_err(|err| WalletError::DexRead {
                    route,
                    detail: SmolStr::new(err.to_string()),
                })
        }
    }))
    .await?;
    let positions = states
        .into_iter()
        .flat_map(|state| state.positions)
        .collect();
    Ok(HyperliquidPerpetualState { positions })
}

async fn read_spot_pairs(
    connector: &MarketParticipantsConnector,
    routes: &[VenueRoute],
) -> Result<Vec<HyperliquidSpotPair>, WalletError> {
    let account = connector.account();
    let pairs = try_join_all(routes.iter().cloned().map(|route| {
        let account = account.clone();
        async move {
            account
                .hyperliquid_spot_pairs(route.clone())
                .await
                .map_err(|err| WalletError::DexRead {
                    route,
                    detail: SmolStr::new(err.to_string()),
                })
        }
    }))
    .await?;
    Ok(pairs.into_iter().flatten().collect())
}

async fn read_open_orders(
    connector: &MarketParticipantsConnector,
    routes: &[VenueRoute],
    address: &WalletAddress,
) -> Result<Vec<HyperliquidOpenOrder>, WalletError> {
    let account = connector.account();
    let orders = try_join_all(routes.iter().cloned().map(|route| {
        let account = account.clone();
        let address = address.clone();
        async move {
            account
                .hyperliquid_open_orders(route.clone(), address)
                .await
                .map_err(|err| WalletError::DexRead {
                    route,
                    detail: SmolStr::new(err.to_string()),
                })
        }
    }))
    .await?;
    Ok(orders.into_iter().flatten().collect())
}
