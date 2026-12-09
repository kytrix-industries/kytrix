use std::sync::Arc;

use ahash::AHashMap;
use futures::StreamExt;
use market_participants_connector::connector::MarketParticipantsConnector;
use market_participants_model::{
    listing::route::VenueListingKey, market::selection::ListingTicker,
};
use tokio::{runtime::Handle, sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::async_bridge::{ChannelSender, WidgetChannel};

use crate::model::{RowError, accept_monotonic};

#[derive(Clone, Debug)]
pub enum WatchListStreamEvent {
    Ticker {
        key: VenueListingKey,
        generation: u64,
        ticker: Box<ListingTicker>,
    },
    Failed {
        key: VenueListingKey,
        generation: u64,
        error: RowError,
    },
}

enum StreamCommand {
    Start {
        key: VenueListingKey,
        generation: u64,
    },
    Stop {
        key: VenueListingKey,
    },
}

pub struct WatchListStreamService {
    channel: WidgetChannel<WatchListStreamEvent>,
    commands: mpsc::UnboundedSender<StreamCommand>,
    root_token: CancellationToken,
}

impl WatchListStreamService {
    pub fn new(
        connector: Arc<MarketParticipantsConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(512, dispatcher);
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

    pub fn start(&self, key: VenueListingKey, generation: u64) {
        let _ = self.commands.send(StreamCommand::Start { key, generation });
    }

    pub fn stop(&self, key: &VenueListingKey) {
        let _ = self.commands.send(StreamCommand::Stop { key: key.clone() });
    }

    pub fn drain_events(&mut self) -> Vec<WatchListStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.root_token.cancel();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for WatchListStreamService {
    fn drop(&mut self) {
        self.root_token.cancel();
    }
}

async fn run_supervisor(
    connector: Arc<MarketParticipantsConnector>,
    mut command_rx: mpsc::UnboundedReceiver<StreamCommand>,
    sender: ChannelSender<WatchListStreamEvent>,
    root_token: CancellationToken,
) {
    let mut active: AHashMap<VenueListingKey, CancellationToken> = AHashMap::with_capacity(16);
    let mut join_set: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            () = root_token.cancelled() => {
                for (_, token) in active.drain() {
                    token.cancel();
                }
                join_set.abort_all();
                while join_set.join_next().await.is_some() {}
                break;
            }
            command = command_rx.recv() => {
                match command {
                    Some(StreamCommand::Start { key, generation }) => {
                        if let Some(prev) = active.remove(&key) {
                            prev.cancel();
                        }
                        let token = root_token.child_token();
                        active.insert(key.clone(), token.clone());
                        let task_connector = Arc::clone(&connector);
                        let task_sender = sender.clone();
                        join_set.spawn(async move {
                            run_listing_stream(
                                task_connector,
                                key,
                                generation,
                                task_sender,
                                token,
                            )
                            .await;
                        });
                    }
                    Some(StreamCommand::Stop { key }) => {
                        if let Some(prev) = active.remove(&key) {
                            prev.cancel();
                        }
                    }
                    None => {
                        for (_, token) in active.drain() {
                            token.cancel();
                        }
                        join_set.abort_all();
                        while join_set.join_next().await.is_some() {}
                        break;
                    }
                }
            }
            Some(_) = join_set.join_next(), if !join_set.is_empty() => {}
        }
    }
}

async fn run_listing_stream(
    connector: Arc<MarketParticipantsConnector>,
    key: VenueListingKey,
    generation: u64,
    sender: ChannelSender<WatchListStreamEvent>,
    cancel: CancellationToken,
) {
    let market = connector.market().market(key.route.clone());
    let stream_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = market.ticker(key.clone()).subscribe() => res,
    };

    let mut stream = match stream_res {
        Ok(stream) => stream,
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = sender
                    .send_event(WatchListStreamEvent::Failed {
                        key,
                        generation,
                        error: RowError::from_market_error(&error),
                    })
                    .await;
            }
            return;
        }
    };

    let mut fetch_fut = Box::pin(market.ticker(key.clone()).fetch());
    let mut fetch_pending = true;
    let mut received_ws_ticker = false;
    let mut highest_monotonic: Option<i64> = None;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            next_item = stream.next() => {
                match next_item {
                    Some(Ok(ticker)) => {
                        received_ws_ticker = true;
                        fetch_pending = false;
                        if accept_monotonic(&mut highest_monotonic, ticker.monotonic_id) {
                            let _ = sender
                                .send_event(WatchListStreamEvent::Ticker {
                                    key: key.clone(),
                                    generation,
                                    ticker: Box::new(ticker),
                                })
                                .await;
                        }
                    }
                    Some(Err(error)) => {
                        if !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WatchListStreamEvent::Failed {
                                    key,
                                    generation,
                                    error: RowError::from_market_error(&error),
                                })
                                .await;
                        }
                        return;
                    }
                    None => {
                        if !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WatchListStreamEvent::Failed {
                                    key,
                                    generation,
                                    error: RowError::StreamClosed,
                                })
                                .await;
                        }
                        return;
                    }
                }
            }
            fetch_res = &mut fetch_fut, if fetch_pending => {
                fetch_pending = false;
                match fetch_res {
                    Ok(ticker) => {
                        if !received_ws_ticker
                            && accept_monotonic(&mut highest_monotonic, ticker.monotonic_id)
                        {
                            let _ = sender
                                .send_event(WatchListStreamEvent::Ticker {
                                    key: key.clone(),
                                    generation,
                                    ticker: Box::new(ticker),
                                })
                                .await;
                        }
                    }
                    Err(error) => {
                        if !received_ws_ticker && !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WatchListStreamEvent::Failed {
                                    key: key.clone(),
                                    generation,
                                    error: RowError::from_market_error(&error),
                                })
                                .await;
                        }
                    }
                }
            }
        }
    }
}
