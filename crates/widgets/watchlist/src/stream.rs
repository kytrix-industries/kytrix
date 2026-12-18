use std::sync::Arc;

use ahash::AHashMap;
use data_core::{
    download::BoxFuture,
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use futures::FutureExt;
use market_model::{
    error::MarketError, instrument::ListingKey, market::Ticker, ports::MarketDataSource,
};
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, WidgetChannel},
    services::LanguageState,
};

use crate::format::{decimal_to_f64, route_display_label, venue_display_name};

const MAX_MICRO_BATCH: usize = 64;
const MAX_BATCH_SAMPLES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowError {
    StreamClosed(StreamCloseReason),
    Market(MarketError),
}

impl RowError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::StreamClosed(reason) => lang
                .translate()
                .try_text(reason.i18n_key())
                .unwrap_or_else(|| lang.text("widget.watchlist.ticker_unavailable")),
            Self::Market(error) => format_market_error(error, lang),
        }
    }
}

pub fn format_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamHealth {
    Unloaded,
    Loading,
    Live,
    Reconnecting(u32),
    Resyncing,
    Failed(RowError),
}

impl StreamHealth {
    pub const fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub const fn is_unloaded(&self) -> bool {
        matches!(self, Self::Unloaded)
    }

    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Unloaded => lang.text("widget.watchlist.status_unloaded"),
            Self::Loading => lang.text("widget.watchlist.status_loading"),
            Self::Live => lang.text("widget.watchlist.status_live"),
            Self::Reconnecting(attempt) => {
                let attempt_s = format_smolstr!("{attempt}");
                lang.translate().format(
                    "widget.watchlist.status_reconnecting",
                    &[("attempt", &attempt_s)],
                )
            }
            Self::Resyncing => lang.text("widget.watchlist.status_resyncing"),
            Self::Failed(_) => lang.text("widget.watchlist.status_failed"),
        }
    }
}

pub fn accept_monotonic(current: &mut Option<i64>, incoming: Option<i64>) -> bool {
    match (*current, incoming) {
        (Some(cur), Some(inc)) if inc < cur => false,
        (_, Some(inc)) => {
            *current = Some(inc);
            true
        }
        (_, None) => true,
    }
}

#[derive(Clone, Debug)]
pub enum WatchlistStreamEvent {
    TickerBatch {
        key: ListingKey,
        generation: u64,
        latest: Box<Ticker>,
        samples: Vec<f32>,
    },
    Status {
        key: ListingKey,
        generation: u64,
        state: StreamState,
    },
    Failed {
        key: ListingKey,
        generation: u64,
        error: RowError,
    },
}

enum StreamCommand {
    Start { key: ListingKey, generation: u64 },
    Stop { key: ListingKey },
}

pub struct WatchlistStreamService {
    channel: WidgetChannel<WatchlistStreamEvent>,
    commands: mpsc::UnboundedSender<StreamCommand>,
    root_token: CancellationToken,
}

impl WatchlistStreamService {
    pub fn new(market: Arc<dyn MarketDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        let channel = WidgetChannel::new(1024, dispatcher);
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

    pub fn start(&self, key: ListingKey, generation: u64) {
        let _ = self.commands.send(StreamCommand::Start { key, generation });
    }

    pub fn stop(&self, key: &ListingKey) {
        let _ = self.commands.send(StreamCommand::Stop { key: key.clone() });
    }

    pub fn drain_events(&mut self) -> Vec<WatchlistStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.root_token.cancel();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for WatchlistStreamService {
    fn drop(&mut self) {
        self.root_token.cancel();
    }
}

async fn run_supervisor(
    market: Arc<dyn MarketDataSource>,
    mut command_rx: mpsc::UnboundedReceiver<StreamCommand>,
    sender: ChannelSender<WatchlistStreamEvent>,
    root_token: CancellationToken,
) {
    let mut active: AHashMap<ListingKey, CancellationToken> = AHashMap::with_capacity(32);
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
                        let task_market = Arc::clone(&market);
                        let task_sender = sender.clone();
                        join_set.spawn(async move {
                            run_listing_stream(
                                task_market,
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

enum DrainOutcome {
    Continue,
    GapDetected,
    Status(StreamState),
    Failed(RowError),
}

async fn run_listing_stream(
    market: Arc<dyn MarketDataSource>,
    key: ListingKey,
    generation: u64,
    sender: ChannelSender<WatchlistStreamEvent>,
    cancel: CancellationToken,
) {
    let stream_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = market.subscribe_ticker(key.clone()) => res,
    };

    let mut stream = match stream_res {
        Ok(stream) => stream,
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = sender
                    .send_event(WatchlistStreamEvent::Failed {
                        key,
                        generation,
                        error: RowError::Market(error),
                    })
                    .await;
            }
            return;
        }
    };

    let mut initial_fetch: Option<BoxFuture<'_, Result<Ticker, MarketError>>> =
        Some(market.ticker(key.clone()));
    let mut resync_fetch: Option<BoxFuture<'_, Result<Ticker, MarketError>>> = None;
    let mut received_ws_ticker = false;
    let mut highest_monotonic: Option<i64> = None;

    loop {
        let initial_active = initial_fetch.is_some();
        let resync_active = resync_fetch.is_some();

        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            first = stream.recv() => {
                let mut latest: Option<Ticker> = None;
                let mut samples: Vec<f32> = Vec::new();
                let mut outcome = fold_stream_item(
                    first,
                    &mut highest_monotonic,
                    &mut latest,
                    &mut samples,
                );

                if matches!(outcome, DrainOutcome::Continue) {
                    let mut count = 1usize;
                    while count < MAX_MICRO_BATCH {
                        let Some(next) = stream.recv().now_or_never() else {
                            break;
                        };
                        count += 1;
                        outcome = fold_stream_item(
                            next,
                            &mut highest_monotonic,
                            &mut latest,
                            &mut samples,
                        );
                        if !matches!(outcome, DrainOutcome::Continue) {
                            break;
                        }
                    }
                }

                if let Some(ticker) = latest {
                    received_ws_ticker = true;
                    initial_fetch = None;
                    if sender
                        .send_event(WatchlistStreamEvent::TickerBatch {
                            key: key.clone(),
                            generation,
                            latest: Box::new(ticker),
                            samples,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }

                match outcome {
                    DrainOutcome::Continue => {}
                    DrainOutcome::GapDetected => {
                        let _ = sender
                            .send_event(WatchlistStreamEvent::Status {
                                key: key.clone(),
                                generation,
                                state: StreamState::Resyncing,
                            })
                            .await;
                        resync_fetch = Some(market.ticker(key.clone()));
                    }
                    DrainOutcome::Status(state) => {
                        if sender
                            .send_event(WatchlistStreamEvent::Status {
                                key: key.clone(),
                                generation,
                                state,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    DrainOutcome::Failed(error) => {
                        if !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WatchlistStreamEvent::Failed {
                                    key,
                                    generation,
                                    error,
                                })
                                .await;
                        }
                        return;
                    }
                }
            }
            fetch_res = async { initial_fetch.as_mut().expect("initial").await }, if initial_active => {
                initial_fetch = None;
                match fetch_res {
                    Ok(ticker) => {
                        if !received_ws_ticker
                            && accept_monotonic(&mut highest_monotonic, ticker.monotonic_id)
                        {
                            let price_f32 = decimal_to_f64(ticker.last) as f32;
                            let samples = if price_f32.is_finite() {
                                vec![price_f32]
                            } else {
                                Vec::new()
                            };
                            let _ = sender
                                .send_event(WatchlistStreamEvent::TickerBatch {
                                    key: key.clone(),
                                    generation,
                                    latest: Box::new(ticker),
                                    samples,
                                })
                                .await;
                        }
                    }
                    Err(error) => {
                        if !received_ws_ticker && !cancel.is_cancelled() {
                            let _ = sender
                                .send_event(WatchlistStreamEvent::Failed {
                                    key: key.clone(),
                                    generation,
                                    error: RowError::Market(error),
                                })
                                .await;
                        }
                    }
                }
            }
            resync_res = async { resync_fetch.as_mut().expect("resync").await }, if resync_active => {
                resync_fetch = None;
                if let Ok(ticker) = resync_res
                    && accept_monotonic(&mut highest_monotonic, ticker.monotonic_id)
                {
                    let price_f32 = decimal_to_f64(ticker.last) as f32;
                    let samples = if price_f32.is_finite() {
                        vec![price_f32]
                    } else {
                        Vec::new()
                    };
                    let _ = sender
                        .send_event(WatchlistStreamEvent::TickerBatch {
                            key: key.clone(),
                            generation,
                            latest: Box::new(ticker),
                            samples,
                        })
                        .await;
                }
            }
        }
    }
}

fn fold_stream_item(
    next: Option<StreamEvent<Ticker>>,
    highest_monotonic: &mut Option<i64>,
    latest: &mut Option<Ticker>,
    samples: &mut Vec<f32>,
) -> DrainOutcome {
    match next {
        Some(StreamEvent::Item(ticker)) => {
            if accept_monotonic(highest_monotonic, ticker.monotonic_id) {
                let price_f32 = decimal_to_f64(ticker.last) as f32;
                if price_f32.is_finite()
                    && samples.len() < MAX_BATCH_SAMPLES
                    && samples.last().copied() != Some(price_f32)
                {
                    samples.push(price_f32);
                }
                *latest = Some(ticker);
            }
            DrainOutcome::Continue
        }
        Some(StreamEvent::GapDetected) => DrainOutcome::GapDetected,
        Some(StreamEvent::Status(StreamState::Closed(reason))) => {
            DrainOutcome::Failed(RowError::StreamClosed(reason))
        }
        Some(StreamEvent::Status(state)) => DrainOutcome::Status(state),
        None => DrainOutcome::Failed(RowError::StreamClosed(StreamCloseReason::Disconnected)),
    }
}
