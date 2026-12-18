use std::{sync::Arc, time::Instant};

use kytrix_model::ports::KytrixDataSource;
use tokio::{runtime::Handle, sync::mpsc, time::Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{FearAndGreedError, FearAndGreedSnapshot, REFRESH_INTERVAL};

const STREAM_EVENT_CAPACITY: usize = 32;
const COMMAND_CAPACITY: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FearAndGreedStreamEvent {
    Fetching,
    Loaded {
        snapshot: Arc<FearAndGreedSnapshot>,
        next_refresh_at: Instant,
    },
    Failed {
        error: FearAndGreedError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamCommand {
    Refresh,
}

pub struct FearAndGreedPollService {
    data_source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<FearAndGreedStreamEvent>,
    commands: Option<mpsc::Sender<StreamCommand>>,
}

impl FearAndGreedPollService {
    pub fn new(
        data_source: Arc<dyn KytrixDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            data_source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher),
            commands: None,
        }
    }

    pub fn start(&mut self, initial_deadline: Option<Instant>) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_CAPACITY);
        self.commands = Some(cmd_tx);
        let data_source = Arc::clone(&self.data_source);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_poll_loop(data_source, cmd_rx, sender, token, initial_deadline).await;
            });
    }

    pub fn request_refresh(&mut self) -> bool {
        if let Some(tx) = &self.commands
            && tx.try_send(StreamCommand::Refresh).is_ok()
        {
            return true;
        }
        false
    }

    pub fn is_running(&mut self) -> bool {
        self.scope.is_active(&())
    }

    pub fn stop(&mut self) {
        self.commands = None;
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<FearAndGreedStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

async fn run_poll_loop(
    data_source: Arc<dyn KytrixDataSource>,
    mut commands: mpsc::Receiver<StreamCommand>,
    sender: ChannelSender<FearAndGreedStreamEvent>,
    token: CancellationToken,
    initial_deadline: Option<Instant>,
) {
    let mut next_refresh: Option<Instant> = initial_deadline.filter(|&d| d > Instant::now());

    if next_refresh.is_none() {
        match run_fetch_round(data_source.as_ref(), &sender, &token).await {
            FetchRoundOutcome::Scheduled(deadline) => next_refresh = Some(deadline),
            FetchRoundOutcome::WaitingForRetry => next_refresh = None,
            FetchRoundOutcome::Cancelled => return,
        }
    }

    loop {
        let should_fetch = if let Some(deadline) = next_refresh {
            let now = Instant::now();
            if now >= deadline {
                true
            } else {
                let refresh_at = TokioInstant::now() + deadline.saturating_duration_since(now);
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    command = commands.recv() => match command {
                        Some(StreamCommand::Refresh) => {
                            while commands.try_recv().is_ok() {}
                            true
                        }
                        None => return,
                    },
                    () = tokio::time::sleep_until(refresh_at) => true,
                }
            }
        } else {
            tokio::select! {
                biased;
                () = token.cancelled() => return,
                command = commands.recv() => match command {
                    Some(StreamCommand::Refresh) => {
                        while commands.try_recv().is_ok() {}
                        true
                    }
                    None => return,
                },
            }
        };

        if should_fetch {
            match run_fetch_round(data_source.as_ref(), &sender, &token).await {
                FetchRoundOutcome::Scheduled(deadline) => next_refresh = Some(deadline),
                FetchRoundOutcome::WaitingForRetry => next_refresh = None,
                FetchRoundOutcome::Cancelled => return,
            }
        }
    }
}

enum FetchRoundOutcome {
    Scheduled(Instant),
    WaitingForRetry,
    Cancelled,
}

async fn run_fetch_round(
    data_source: &dyn KytrixDataSource,
    sender: &ChannelSender<FearAndGreedStreamEvent>,
    token: &CancellationToken,
) -> FetchRoundOutcome {
    if sender
        .send_event(FearAndGreedStreamEvent::Fetching)
        .await
        .is_err()
    {
        return FetchRoundOutcome::Cancelled;
    }

    let response = tokio::select! {
        biased;
        () = token.cancelled() => return FetchRoundOutcome::Cancelled,
        response = data_source.fetch_fear_and_greed() => response,
    };

    let snapshot = match response {
        Ok(index) => match FearAndGreedSnapshot::from_model(index) {
            Ok(snapshot) => Arc::new(snapshot),
            Err(error) => {
                let _ = sender
                    .send_event(FearAndGreedStreamEvent::Failed {
                        error: FearAndGreedError::Data(error),
                    })
                    .await;
                return FetchRoundOutcome::WaitingForRetry;
            }
        },
        Err(error) => {
            let _ = sender
                .send_event(FearAndGreedStreamEvent::Failed {
                    error: FearAndGreedError::from(error),
                })
                .await;
            return FetchRoundOutcome::WaitingForRetry;
        }
    };

    let next_refresh_at = Instant::now() + REFRESH_INTERVAL;
    if sender
        .send_event(FearAndGreedStreamEvent::Loaded {
            snapshot,
            next_refresh_at,
        })
        .await
        .is_err()
    {
        return FetchRoundOutcome::Cancelled;
    }

    FetchRoundOutcome::Scheduled(next_refresh_at)
}
