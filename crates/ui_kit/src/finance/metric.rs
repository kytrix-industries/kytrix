use smol_str::{SmolStr, format_smolstr};
use ui_core::tree::NodeId;

use crate::{
    controls::feedback::{Badge, BadgeTone},
    kit::context::UiContext,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedStatus {
    Connected { latency_ms: u32, hz: u32 },
    Reconnecting { attempt: u32, max: u32 },
    Stale,
    Disconnected,
}

widget_struct! {
    pub struct FeedStatusPill {}
    const new(status: FeedStatus => status: FeedStatus = status)
    setters {}
}

impl FeedStatusPill {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let (label, tone, dot) = match self.status {
            FeedStatus::Connected { latency_ms, hz } => (
                format_smolstr!("WS {latency_ms}ms · {hz}Hz"),
                BadgeTone::Up,
                true,
            ),
            FeedStatus::Reconnecting { attempt, max } => (
                format_smolstr!("Reconnecting {attempt}/{max}"),
                BadgeTone::Warning,
                true,
            ),
            FeedStatus::Stale => (SmolStr::new_static("Stale Feed"), BadgeTone::Warning, false),
            FeedStatus::Disconnected => (SmolStr::new_static("Offline"), BadgeTone::Danger, false),
        };
        Badge::new(label)
            .tone(tone)
            .live_dot(dot)
            .mount(ctx, parent)
            .root()
    }
}
