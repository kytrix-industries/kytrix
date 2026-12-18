use smol_str::SmolStr;

use crate::time::UnixMillis;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WsConnectionState {
    Connecting,
    Connected,
    Reconnecting,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WsConnectionMetrics {
    pub id: SmolStr,
    pub label: SmolStr,
    pub short_label: SmolStr,
    pub scope: SmolStr,
    pub state: WsConnectionState,
    pub rtt_ms: Option<u32>,
    pub updated_at: UnixMillis,
}
