use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use kytrix_model::ports::KytrixDataSource;
use tokio::{
    runtime::Handle,
    sync::mpsc,
    time::{Instant as TokioInstant, timeout},
};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{ATTEMPT_TIMEOUT, EtfError, EtfSnapshot, REFRESH_INTERVAL, parse_etf};

const STREAM_EVENT_CAPACITY: usize = 32;
const COMMAND_CAPACITY: usize = 4;

#[derive(Clone, Debug)]
pub enum EtfStreamEvent {
    Fetching,
    Loaded {
        snapshot: Arc<EtfSnapshot>,
        next_refresh_at: Instant,
    },
    Failed {
        error: EtfError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamCommand {
    Refresh,
}

pub struct EtfPollService {
    data_source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<EtfStreamEvent, (), u64>,
    commands: Option<mpsc::Sender<StreamCommand>>,
}

impl EtfPollService {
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

    pub fn drain_events(&mut self) -> Vec<EtfStreamEvent> {
        self.channel.drain_events()
    }

    pub fn take_countdown_secs(&self) -> Option<u64> {
        self.channel
            .take_latest()
            .into_iter()
            .last()
            .map(|(_, secs)| secs)
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

fn next_countdown_delay(remaining: Duration) -> Duration {
    let total_secs = remaining.as_millis().div_ceil(1_000) as u64;
    if total_secs > 60 {
        let rem_in_min = total_secs % 60;
        let wait_secs = if rem_in_min == 0 { 60 } else { rem_in_min };
        Duration::from_secs(wait_secs)
    } else {
        Duration::from_secs(1)
    }
}

async fn run_poll_loop(
    data_source: Arc<dyn KytrixDataSource>,
    mut commands: mpsc::Receiver<StreamCommand>,
    sender: ChannelSender<EtfStreamEvent, (), u64>,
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
                let remaining = deadline.saturating_duration_since(now);
                let tick_step = next_countdown_delay(remaining);
                let now_tokio = TokioInstant::now();
                let refresh_at = now_tokio + remaining;
                let tick_at = (now_tokio + tick_step).min(refresh_at);
                let has_tick_before_refresh = tick_at < refresh_at;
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
                    () = tokio::time::sleep_until(tick_at), if has_tick_before_refresh => {
                        let rem_ms = deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u64;
                        sender.publish_latest((), rem_ms.div_ceil(1_000));
                        false
                    }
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
    sender: &ChannelSender<EtfStreamEvent, (), u64>,
    token: &CancellationToken,
) -> FetchRoundOutcome {
    if sender.send_event(EtfStreamEvent::Fetching).await.is_err() {
        return FetchRoundOutcome::Cancelled;
    }

    let response = tokio::select! {
        biased;
        () = token.cancelled() => return FetchRoundOutcome::Cancelled,
        response = timeout(ATTEMPT_TIMEOUT, data_source.fetch_cryptocurrency_etf()) => response,
    };

    let snapshot = match response {
        Ok(Ok(data)) => match parse_etf(data) {
            Ok(parsed) => Arc::new(parsed),
            Err(error) => {
                let _ = sender
                    .send_event(EtfStreamEvent::Failed {
                        error: EtfError::Parse(error),
                    })
                    .await;
                return FetchRoundOutcome::WaitingForRetry;
            }
        },
        Ok(Err(error)) => {
            let _ = sender
                .send_event(EtfStreamEvent::Failed {
                    error: EtfError::from(error),
                })
                .await;
            return FetchRoundOutcome::WaitingForRetry;
        }
        Err(_) => {
            let _ = sender
                .send_event(EtfStreamEvent::Failed {
                    error: EtfError::Timeout(ATTEMPT_TIMEOUT),
                })
                .await;
            return FetchRoundOutcome::WaitingForRetry;
        }
    };

    let next_refresh_at = Instant::now() + REFRESH_INTERVAL;
    if sender
        .send_event(EtfStreamEvent::Loaded {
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
