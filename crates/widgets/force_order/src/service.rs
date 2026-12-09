use std::{collections::VecDeque, sync::Arc};

use ahash::AHashMap;
use futures::{StreamExt, future::select_all};
use market_participants_connector::{
    connector::MarketParticipantsConnector,
    market::{domain::DisconnectReason, error::MarketError},
};
use market_participants_model::{
    error::ModelError,
    listing::route::{VenueListingKey, VenueRoute},
};
use smol_str::format_smolstr;
use tokio::{runtime::Handle, sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::async_bridge::{ChannelSender, WidgetChannel};

use crate::model::{ForceOrderEntry, ForceOrderError, ForceOrderListingMeta};

const CHANNEL_CAPACITY: usize = 512;
const PER_ROUTE_QUEUE_CAPACITY: usize = 64;

#[derive(Clone, Debug)]
pub enum ForceOrderStreamEvent {
    RouteConnected {
        route: VenueRoute,
        generation: u64,
    },
    Order {
        route: VenueRoute,
        generation: u64,
        entry: Box<ForceOrderEntry>,
    },
    RouteFailed {
        route: VenueRoute,
        generation: u64,
        error: ForceOrderError,
    },
}

enum RouteWorkerMessage {
    Connected,
    Order(Box<ForceOrderEntry>),
    Failed(ForceOrderError),
}

enum StreamCommand {
    StartRoute {
        route: VenueRoute,
        generation: u64,
        listings: Arc<AHashMap<VenueListingKey, ForceOrderListingMeta>>,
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

pub struct ForceOrderStreamService {
    channel: WidgetChannel<ForceOrderStreamEvent>,
    commands: mpsc::UnboundedSender<StreamCommand>,
    root_token: CancellationToken,
}

impl ForceOrderStreamService {
    pub fn new(
        connector: Arc<MarketParticipantsConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(CHANNEL_CAPACITY, dispatcher);
        let sender = channel.sender();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let root_token = CancellationToken::new();
        let supervisor_token = root_token.clone();

        runtime.spawn(run_supervisor(
            connector,
            command_rx,
            sender,
            supervisor_token,
        ));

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
        listings: Arc<AHashMap<VenueListingKey, ForceOrderListingMeta>>,
    ) {
        let _ = self.commands.send(StreamCommand::StartRoute {
            route,
            generation,
            listings,
        });
    }

    pub fn stop_route(&self, route: &VenueRoute) {
        let _ = self.commands.send(StreamCommand::StopRoute {
            route: route.clone(),
        });
    }

    pub fn drain_events(&mut self) -> Vec<ForceOrderStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.root_token.cancel();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for ForceOrderStreamService {
    fn drop(&mut self) {
        self.root_token.cancel();
    }
}

async fn run_supervisor(
    connector: Arc<MarketParticipantsConnector>,
    mut command_rx: mpsc::UnboundedReceiver<StreamCommand>,
    sender: ChannelSender<ForceOrderStreamEvent>,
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
                        listings,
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
                        let worker_connector = Arc::clone(&connector);
                        join_set.spawn(async move {
                            run_route_worker(worker_connector, route, listings, tx, token).await;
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
                        ForceOrderStreamEvent::RouteConnected { route, generation }
                    }
                    RouteWorkerMessage::Order(entry) => ForceOrderStreamEvent::Order {
                        route,
                        generation,
                        entry,
                    },
                    RouteWorkerMessage::Failed(error) => {
                        workers.remove(&route);
                        ForceOrderStreamEvent::RouteFailed {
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
    connector: Arc<MarketParticipantsConnector>,
    route: VenueRoute,
    listings: Arc<AHashMap<VenueListingKey, ForceOrderListingMeta>>,
    tx: mpsc::Sender<RouteWorkerMessage>,
    cancel: CancellationToken,
) {
    let market = connector.market();
    let subscribed = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = market.subscribe_force_order_on(route) => res,
    };

    let mut stream = match subscribed {
        Ok(stream) => stream,
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = tx
                    .send(RouteWorkerMessage::Failed(
                        ForceOrderError::from_market_error(&error),
                    ))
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
            next = stream.next() => {
                match next {
                    Some(Ok(order)) => {
                        let Some(meta) = listings.get(&order.listing).cloned() else {
                            continue;
                        };
                        if tx
                            .send(RouteWorkerMessage::Order(Box::new(ForceOrderEntry {
                                order,
                                meta,
                            })))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(Err(MarketError::Model(model_error)))
                        if matches!(
                            model_error.as_ref(),
                            ModelError::UnsupportedInstrumentKind { .. }
                        ) => {}
                    Some(Err(error)) => {
                        if !cancel.is_cancelled() {
                            let _ = tx
                                .send(RouteWorkerMessage::Failed(
                                    ForceOrderError::from_market_error(&error),
                                ))
                                .await;
                        }
                        return;
                    }
                    None => {
                        if !cancel.is_cancelled() {
                            let _ = tx
                                .send(RouteWorkerMessage::Failed(
                                    ForceOrderError::Disconnected {
                                        cause: format_smolstr!("{}", DisconnectReason::Normal),
                                    },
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
