use std::{collections::VecDeque, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::{
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use futures::future::select_all;
use market_model::{
    error::MarketError, instrument::ListingKey, market::ForceOrder, ports::MarketDataSource,
    venue::VenueRoute,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::{runtime::Handle, sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, WidgetChannel},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::format::{route_display_label, venue_display_name};

const CHANNEL_CAPACITY: usize = 2_048;
const PER_ROUTE_QUEUE_CAPACITY: usize = 128;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LiquidationsError {
    #[error(transparent)]
    Market(#[from] MarketError),
    #[error("liquidations stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl LiquidationsError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Market(MarketError::VenueNotLoaded(_)) => "market_not_loaded",
            Self::Market(MarketError::CredentialsRequired(_)) => "credentials_required",
            Self::Market(MarketError::UnsupportedCapability { .. }) => "unsupported_capability",
            Self::Market(MarketError::ListingNotFound(_)) => "listing_not_found",
            Self::Market(MarketError::NoOrderBook) => "no_order_book",
            Self::Market(MarketError::RateLimited) => "rate_limited",
            Self::Market(MarketError::Network { .. }) => "network",
            Self::Market(MarketError::Timeout) => "timeout",
            Self::Market(MarketError::Protocol { .. }) => "protocol",
            Self::Market(MarketError::InvalidRequest { .. }) => "invalid_request",
            Self::Market(MarketError::Cancelled) => "cancelled",
            Self::Market(MarketError::ServiceClosed) => "service_closed",
            Self::StreamClosed(_) => "disconnected",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Market(error) => localize_market_error(error, lang),
            Self::StreamClosed(reason) => {
                if let Some(text) = lang.translate().try_text(reason.i18n_key()) {
                    text
                } else {
                    let cause = format_smolstr!("{reason:?}");
                    lang.translate()
                        .format("error.market.disconnected", &[("cause", &cause)])
                }
            }
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = venue_display_name(*venue, lang);
            lang.translate().format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability { route, capability } => {
            let route_label = route_display_label(route, lang);
            let cap_label = format_smolstr!("{capability:?}");
            lang.translate()
                .format(key, &[("capability", &cap_label), ("route", &route_label)])
        }
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => lang.translate().format(key, &[("operation", reason)]),
        _ => lang.text(key),
    }
}

#[derive(Clone, Debug)]
pub enum LiquidationsStreamEvent {
    RouteConnected {
        route: VenueRoute,
        generation: u64,
    },
    Order {
        route: VenueRoute,
        generation: u64,
        order: ForceOrder,
    },
    RouteFailed {
        route: VenueRoute,
        generation: u64,
        error: LiquidationsError,
    },
}

enum RouteWorkerMessage {
    Connected,
    Order(ForceOrder),
    Failed(LiquidationsError),
}

enum StreamCommand {
    StartRoute {
        route: VenueRoute,
        generation: u64,
        allowed_listings: Arc<AHashSet<ListingKey>>,
    },
    StopRoute {
        route: VenueRoute,
    },
}

struct RouteReceiver {
    route: VenueRoute,
    generation: u64,
    rx: mpsc::Receiver<RouteWorkerMessage>,
}

pub struct LiquidationsStreamService {
    channel: WidgetChannel<LiquidationsStreamEvent>,
    commands: mpsc::UnboundedSender<StreamCommand>,
    root_token: CancellationToken,
}

impl LiquidationsStreamService {
    pub fn new(market: Arc<dyn MarketDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        let channel = WidgetChannel::new(CHANNEL_CAPACITY, dispatcher);
        let sender = channel.sender();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let root_token = CancellationToken::new();
        let supervisor_token = root_token.clone();

        runtime.spawn(run_supervisor(market, command_rx, sender, supervisor_token));

        Self {
            channel,
            commands,
            root_token,
        }
    }

    pub fn start_route(
        &self,
        route: VenueRoute,
        generation: u64,
        allowed_listings: Arc<AHashSet<ListingKey>>,
    ) {
        let _ = self.commands.send(StreamCommand::StartRoute {
            route,
            generation,
            allowed_listings,
        });
    }

    pub fn stop_route(&self, route: &VenueRoute) {
        let _ = self.commands.send(StreamCommand::StopRoute {
            route: route.clone(),
        });
    }

    pub fn drain_events(&mut self, out: &mut Vec<LiquidationsStreamEvent>) {
        out.clear();
        out.extend(self.channel.drain_events());
    }

    pub fn shutdown(&mut self) {
        self.root_token.cancel();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for LiquidationsStreamService {
    fn drop(&mut self) {
        self.root_token.cancel();
    }
}

async fn run_supervisor(
    market: Arc<dyn MarketDataSource>,
    mut command_rx: mpsc::UnboundedReceiver<StreamCommand>,
    sender: ChannelSender<LiquidationsStreamEvent>,
    root_token: CancellationToken,
) {
    let mut workers: AHashMap<VenueRoute, CancellationToken> = AHashMap::with_capacity(4);
    let mut queues: VecDeque<RouteReceiver> = VecDeque::with_capacity(4);
    let mut join_set: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            () = root_token.cancelled() => {
                cancel_all_workers(&mut workers, &mut queues, &mut join_set).await;
                break;
            }
            command = command_rx.recv() => {
                match command {
                    Some(StreamCommand::StartRoute {
                        route,
                        generation,
                        allowed_listings,
                    }) => {
                        stop_worker(&mut workers, &mut queues, &route);
                        let token = root_token.child_token();
                        let (tx, rx) = mpsc::channel(PER_ROUTE_QUEUE_CAPACITY);
                        workers.insert(route.clone(), token.clone());
                        queues.push_back(RouteReceiver {
                            route: route.clone(),
                            generation,
                            rx,
                        });
                        let worker_market = Arc::clone(&market);
                        join_set.spawn(async move {
                            run_route_worker(worker_market, route, allowed_listings, tx, token).await;
                        });
                    }
                    Some(StreamCommand::StopRoute { route }) => {
                        stop_worker(&mut workers, &mut queues, &route);
                    }
                    None => {
                        cancel_all_workers(&mut workers, &mut queues, &mut join_set).await;
                        break;
                    }
                }
            }
            Some(_) = join_set.join_next(), if !join_set.is_empty() => {}
            (route, generation, maybe_msg) = recv_fair(&mut queues), if !queues.is_empty() => {
                let Some(msg) = maybe_msg else {
                    continue;
                };
                let event = match msg {
                    RouteWorkerMessage::Connected => {
                        LiquidationsStreamEvent::RouteConnected { route, generation }
                    }
                    RouteWorkerMessage::Order(order) => LiquidationsStreamEvent::Order {
                        route,
                        generation,
                        order,
                    },
                    RouteWorkerMessage::Failed(error) => {
                        workers.remove(&route);
                        LiquidationsStreamEvent::RouteFailed {
                            route,
                            generation,
                            error,
                        }
                    }
                };
                if sender.send_event(event).await.is_err() {
                    cancel_all_workers(&mut workers, &mut queues, &mut join_set).await;
                    break;
                }
            }
        }
    }
}

fn stop_worker(
    workers: &mut AHashMap<VenueRoute, CancellationToken>,
    queues: &mut VecDeque<RouteReceiver>,
    route: &VenueRoute,
) {
    if let Some(prev) = workers.remove(route) {
        prev.cancel();
    }
    queues.retain(|entry| &entry.route != route);
}

async fn cancel_all_workers(
    workers: &mut AHashMap<VenueRoute, CancellationToken>,
    queues: &mut VecDeque<RouteReceiver>,
    join_set: &mut JoinSet<()>,
) {
    for (_, token) in workers.drain() {
        token.cancel();
    }
    queues.clear();
    join_set.abort_all();
    while join_set.join_next().await.is_some() {}
}

async fn recv_fair(
    queues: &mut VecDeque<RouteReceiver>,
) -> (VenueRoute, u64, Option<RouteWorkerMessage>) {
    let len = queues.len();
    for offset in 0..len {
        match queues[offset].rx.try_recv() {
            Ok(msg) => {
                let entry = queues.remove(offset).expect("queue offset is valid");
                let route = entry.route.clone();
                let generation = entry.generation;
                queues.push_back(entry);
                return (route, generation, Some(msg));
            }
            Err(mpsc::error::TryRecvError::Disconnected) => {
                let entry = queues.remove(offset).expect("queue offset is valid");
                return (entry.route, entry.generation, None);
            }
            Err(mpsc::error::TryRecvError::Empty) => {}
        }
    }

    let (result, idx) = {
        let mut futs = Vec::with_capacity(queues.len());
        for entry in queues.iter_mut() {
            futs.push(Box::pin(entry.rx.recv()));
        }
        let (res, idx, _) = select_all(futs).await;
        (res, idx)
    };

    let entry = queues.remove(idx).expect("select index is valid");
    let route = entry.route.clone();
    let generation = entry.generation;
    if result.is_some() {
        queues.push_back(entry);
    }
    (route, generation, result)
}

async fn run_route_worker(
    market: Arc<dyn MarketDataSource>,
    route: VenueRoute,
    allowed_listings: Arc<AHashSet<ListingKey>>,
    tx: mpsc::Sender<RouteWorkerMessage>,
    cancel: CancellationToken,
) {
    let subscribed = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = market.subscribe_force_orders(route) => res,
    };

    let mut stream = match subscribed {
        Ok(stream) => stream,
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = tx
                    .send(RouteWorkerMessage::Failed(LiquidationsError::Market(error)))
                    .await;
            }
            return;
        }
    };

    if tx.send(RouteWorkerMessage::Connected).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            next = stream.recv() => {
                match next {
                    Some(StreamEvent::Item(order)) => {
                        if !allowed_listings.contains(&order.listing) {
                            continue;
                        }
                        if tx.send(RouteWorkerMessage::Order(order)).await.is_err() {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {}
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if !cancel.is_cancelled() {
                            let error = match reason {
                                StreamCloseReason::ServiceClosed => {
                                    LiquidationsError::Market(MarketError::ServiceClosed)
                                }
                                other => LiquidationsError::StreamClosed(other),
                            };
                            let _ = tx.send(RouteWorkerMessage::Failed(error)).await;
                        }
                        return;
                    }
                    Some(StreamEvent::Status(_)) => {}
                    None => {
                        if !cancel.is_cancelled() {
                            let _ = tx
                                .send(RouteWorkerMessage::Failed(
                                    LiquidationsError::StreamClosed(StreamCloseReason::Disconnected),
                                ))
                                .await;
                        }
                        return;
                    }
                }
            }
        }
    }
}
