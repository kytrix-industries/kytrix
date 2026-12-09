pub mod async_bridge;
pub mod contract;
pub mod descriptor;
pub mod follow;
pub mod identity;
pub mod pane;
pub mod registry;
pub mod services;
pub mod status;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod warm_cache;

pub mod prelude {
    pub use crate::{
        async_bridge::{
            CausalEvent, ChannelSender, KeyedRpcRunner, LatestSlot, RpcCompletion, RpcRequestId,
            StreamEpoch, StreamScope, WidgetChannel,
        },
        contract::{
            ExtractedTab, InstrumentTabWidget, TabHeaderItem, TabSlot, TabbedInstrumentHost,
            Widget, WidgetContext, WidgetInit, WidgetOutbox,
        },
        descriptor::{
            DEFAULT_PANE_MIN_HEIGHT, DEFAULT_PANE_MIN_WIDTH, InstrumentCapabilitySpec,
            InstrumentKindFilter, InstrumentRole, WidgetCategory, WidgetDescriptor,
        },
        follow::{
            FollowBroadcast, FollowGroupBadgeColors, FollowMissingTabPolicy, FollowOutcome,
            InstrumentFollowHub, follow_group_colors, follow_group_label,
        },
        identity::{
            FollowGroup, InvalidWidgetId, PaneId, SplitId, TabId, WidgetId, WidgetInstanceId,
            WorkspaceId,
        },
        pane::{
            CLOSE_DURATION_S, ChromeAction, DockZone, DragOrigin, DropPreviewOverlay, DropTarget,
            GalleryOverlay, GalleryPhase, GalleryStateSnapshot, OPEN_DURATION_S, PaneChrome,
            PaneDragController, SplitNode, SplitPlacement, SplitTree, StageEnv, WorkspaceManager,
            WorkspaceStage,
        },
        registry::{WidgetRegistration, WidgetRegistry, WidgetRegistryError},
        services::{
            AccountState, CatalogState, HostActions, InstrumentPickerPurpose,
            InstrumentPickerRequest, LanguageState, NetworkConfigState, PickerHandle, ServiceMap,
            WidgetHost,
        },
        status::{FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState, WidgetSurface},
        warm_cache::{WarmKey, WarmPayload, WorkspaceWarmCache},
    };
}
