use std::sync::{Mutex, PoisonError};

use crate::error::EngineError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AckAction {
    AckNow,
    Defer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Initial,
    Mapped,
}

pub(crate) struct ConfigureLatch {
    phase: Phase,
    pending: Option<u32>,
    changed: bool,
}

impl ConfigureLatch {
    pub(crate) const fn new() -> Self {
        Self {
            phase: Phase::Initial,
            pending: None,
            changed: false,
        }
    }

    pub(crate) fn on_toplevel_configure(&mut self, buffer_state_changed: bool) {
        if buffer_state_changed {
            self.changed = true;
        }
    }

    pub(crate) fn on_surface_configure(&mut self, serial: u32) -> AckAction {
        if self.phase == Phase::Initial {
            self.phase = Phase::Mapped;
            self.changed = false;
            return AckAction::AckNow;
        }
        if self.changed {
            self.pending = Some(serial);
            AckAction::Defer
        } else {
            AckAction::AckNow
        }
    }

    pub(crate) fn take_pending(&mut self) -> Option<u32> {
        let serial = self.pending.take()?;
        self.changed = false;
        Some(serial)
    }
}

pub(crate) struct ConfigureAck {
    pending: Mutex<Option<u32>>,
    deliver: Box<dyn Fn(u32) -> Result<(), EngineError> + Send + Sync>,
}

impl ConfigureAck {
    pub(crate) fn new(
        deliver: impl Fn(u32) -> Result<(), EngineError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            pending: Mutex::new(None),
            deliver: Box::new(deliver),
        }
    }

    pub(crate) fn note_pending(&self, serial: u32) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(serial);
    }

    pub(crate) fn clear_pending(&self) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    pub(crate) fn ack_pending(&self) -> Result<(), EngineError> {
        let serial = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match serial {
            Some(serial) => (self.deliver)(serial),
            None => Ok(()),
        }
    }
}

pub(crate) fn ack_configure_immediately(
    renders: bool,
    scheduled: bool,
    committed: bool,
    frame_ready: bool,
) -> bool {
    if !renders {
        return true;
    }
    if scheduled {
        return !committed;
    }
    frame_ready
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{AckAction, ConfigureAck, ConfigureLatch, ack_configure_immediately};
    use crate::error::EngineError;

    #[test]
    fn an_invisible_or_renderer_less_window_acks_immediately() {
        assert!(ack_configure_immediately(false, false, false, false));
        assert!(
            ack_configure_immediately(false, false, true, true),
            "不可见窗口的 configure 必须立即 ack 兜底（不等帧/不等 callback）"
        );
    }

    #[test]
    fn a_scheduled_frame_without_a_commit_acks_immediately() {
        assert!(ack_configure_immediately(true, true, false, false));
        assert!(
            ack_configure_immediately(true, true, false, true),
            "已产 token 但没提交的帧必须立即 ack 兜底，否则 configure 会一直挂到下一帧"
        );
    }

    #[test]
    fn a_committed_frame_is_acked_by_the_submit_path_instead_of_the_fallback() {
        assert!(!ack_configure_immediately(true, true, true, false));
        assert!(
            !ack_configure_immediately(true, true, true, true),
            "已提交帧的 serial 在 FrameSink::submit 里 ack 过，兜底路径不得重复投递"
        );
    }

    #[test]
    fn an_unscheduled_window_acks_only_when_its_callback_gate_is_open() {
        assert!(
            ack_configure_immediately(true, false, false, true),
            "没有可构建帧但 gate 空闲时必须立即 ack 兜底"
        );
        assert!(
            !ack_configure_immediately(true, false, false, false),
            "gate 关闭说明在等 vsync callback，serial 留给随后那次提交"
        );
    }

    fn mapped() -> ConfigureLatch {
        let mut latch = ConfigureLatch::new();
        assert_eq!(
            latch.on_surface_configure(1),
            AckAction::AckNow,
            "初始 configure 必须立即 ack（否则不能 attach buffer 映射）"
        );
        latch
    }

    #[test]
    fn the_initial_configure_is_acked_immediately() {
        let mut latch = ConfigureLatch::new();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(7), AckAction::AckNow);
        assert_eq!(
            latch.take_pending(),
            None,
            "初始 configure 已经 ack 过，不得再排队等帧"
        );

        assert_eq!(latch.on_surface_configure(8), AckAction::AckNow);
        assert_eq!(latch.take_pending(), None);
    }

    #[test]
    fn a_buffer_state_change_waits_for_the_frame_to_be_built() {
        let mut latch = mapped();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(9), AckAction::Defer);
        assert_eq!(
            latch.take_pending(),
            Some(9),
            "帧构建完成之后才把 serial 交给 ack 路径"
        );
        assert_eq!(latch.take_pending(), None, "同一个 serial 只能 ack 一次");
    }

    #[test]
    fn only_the_last_configure_is_acked() {
        let mut latch = mapped();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(10), AckAction::Defer);
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(11), AckAction::Defer);
        assert_eq!(
            latch.pending,
            Some(11),
            "pending 只保留最后一条 configure 的 serial"
        );
        assert_eq!(latch.take_pending(), Some(11));
        assert_eq!(
            latch.take_pending(),
            None,
            "10 已被 11 隐式消费，不得再 ack"
        );
    }

    #[test]
    fn an_unchanged_configure_is_acked_immediately() {
        let mut latch = mapped();
        latch.on_toplevel_configure(false);
        assert_eq!(latch.on_surface_configure(12), AckAction::AckNow);
        assert_eq!(latch.take_pending(), None);

        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(13), AckAction::Defer);
        assert_eq!(latch.on_surface_configure(14), AckAction::Defer);
        assert_eq!(latch.take_pending(), Some(14));
    }

    #[test]
    fn an_unchanged_configure_after_a_taken_serial_is_acked_immediately() {
        let mut latch = mapped();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(12), AckAction::Defer);
        assert_eq!(latch.take_pending(), Some(12));
        latch.on_toplevel_configure(false);
        assert_eq!(latch.on_surface_configure(13), AckAction::AckNow);
        assert_eq!(
            latch.take_pending(),
            None,
            "立即 ack 的更新 configure 已经隐式消费更早的 serial"
        );
    }

    #[test]
    fn a_resize_sequence_acks_once_per_built_frame() {
        let mut latch = mapped();
        let mut serial = 20;
        for _ in 0..30 {
            latch.on_toplevel_configure(true);
            assert_eq!(latch.on_surface_configure(serial), AckAction::Defer);
            assert_eq!(latch.take_pending(), Some(serial));
            serial += 1;
        }
        assert_eq!(latch.take_pending(), None);
        assert_eq!(latch.on_surface_configure(serial), AckAction::AckNow);
    }

    #[test]
    fn an_idle_window_keeps_its_pending_serial() {
        let mut latch = mapped();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.on_surface_configure(40), AckAction::Defer);

        for _ in 0..3 {
            latch.on_toplevel_configure(false);
            assert_eq!(latch.pending, Some(40), "空闲期间 pending 不得丢失");
        }
        assert_eq!(latch.take_pending(), Some(40));
    }

    #[test]
    fn taking_a_pending_serial_before_the_surface_configure_does_not_clear_the_change() {
        let mut latch = mapped();
        latch.on_toplevel_configure(true);
        assert_eq!(latch.take_pending(), None, "还没有 pending serial");
        assert_eq!(
            latch.on_surface_configure(50),
            AckAction::Defer,
            "changed 必须保留到该 configure 被 ack"
        );
        assert_eq!(latch.take_pending(), Some(50));
    }

    #[test]
    fn latches_are_independent_per_window() {
        let mut first = mapped();
        let mut second = mapped();
        first.on_toplevel_configure(true);
        assert_eq!(first.on_surface_configure(60), AckAction::Defer);
        second.on_toplevel_configure(true);
        assert_eq!(second.on_surface_configure(61), AckAction::Defer);

        assert_eq!(second.take_pending(), Some(61));
        assert_eq!(
            first.pending,
            Some(60),
            "另一窗口的 ack 不得消费本窗口的 pending"
        );
        assert_eq!(first.take_pending(), Some(60));
    }

    fn recording_ack() -> (Arc<ConfigureAck>, Arc<Mutex<Vec<u32>>>) {
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&delivered);
        let ack = Arc::new(ConfigureAck::new(move |serial| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(serial);
            Ok(())
        }));
        (ack, delivered)
    }

    #[test]
    fn a_pending_configure_is_delivered_exactly_once() {
        let (ack, delivered) = recording_ack();
        ack.note_pending(7);
        assert!(ack.ack_pending().is_ok());
        assert!(
            ack.ack_pending().is_ok(),
            "没有 pending 时 ack 是空操作，不是错误"
        );
        assert_eq!(
            delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_slice(),
            [7],
            "同一个 serial 只能投递一次"
        );
    }

    #[test]
    fn only_the_latest_configure_reaches_the_compositor() {
        let (ack, delivered) = recording_ack();
        ack.note_pending(1);
        ack.note_pending(2);
        ack.note_pending(3);
        assert!(ack.ack_pending().is_ok());
        assert_eq!(
            delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_slice(),
            [3],
            "ack 最后一个 serial 隐式消费之前的 configure"
        );
    }

    #[test]
    fn clearing_a_delivered_serial_after_an_immediate_ack_prevents_a_stale_ack() {
        let (ack, delivered) = recording_ack();
        ack.note_pending(13);
        ack.clear_pending();
        assert!(ack.ack_pending().is_ok());
        assert!(
            delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "更新的 configure 已经立即 ack，旧 serial 不得再补 ack"
        );
    }

    #[test]
    fn a_failed_delivery_is_reported_and_consumes_the_serial() {
        let ack = ConfigureAck::new(|_| {
            Err(EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("ack failed"),
            })
        });
        ack.note_pending(9);
        assert!(ack.ack_pending().is_err());
        assert!(
            ack.ack_pending().is_ok(),
            "失败的 serial 不得无限重试（连接级错误由事件循环报告）"
        );
    }

    #[test]
    fn an_ack_handle_is_shared_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ConfigureAck>();
    }
}
