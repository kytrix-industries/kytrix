pub mod async_bridge;
pub mod contract;
pub mod descriptor;
pub mod follow;
pub mod identity;
pub mod pane;
pub mod persistence;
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
            InstrumentFollowHub, follow_group_colors, follow_group_icon, follow_group_label,
        },
        identity::{
            FollowGroup, InvalidWidgetId, PaneId, SplitId, TabId, WidgetId, WidgetInstanceId,
            WorkspaceId,
        },
        pane::{
            CLOSE_DURATION_S, ChromeAction, DockZone, DragOrigin, DropPreviewOverlay, DropTarget,
            FLOATING_DRAG_Z_INDEX, FLOATING_PANE_OPACITY, FLOATING_TAB_OPACITY, GalleryOverlay,
            GalleryPhase, GalleryStateSnapshot, OPEN_DURATION_S, PANE_ENTER_DURATION_S,
            PANE_ENTER_SCALE_FROM, PANE_EXIT_DURATION_S, PANE_EXIT_SCALE_TO, PANE_POPOVER_Z_INDEX,
            PaneChrome, PaneChromeNodes, PaneClosePhase, PaneDragController, PaneDragPhase,
            PaneDragStateSnapshot, PaneEnterPhase, PaneLifecycleSnapshot, ParentSplitInfo,
            SPLIT_ENTER_REVEAL_THRESHOLD_T, SplitAnimKind, SplitNode, SplitPlacement, SplitSide,
            SplitTree, StageEnv, WorkspaceManager, WorkspaceStage,
        },
        persistence::{
            InstrumentTabSpec, PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio,
            VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfig,
            WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceLayout, WorkspaceLoadResult,
            WorkspaceNameError, WorkspaceRecovery, WorkspaceStore, WorkspaceStoreError,
            WorkspacesDocument, decode_or_default, load_or_recover, save_atomic,
            validate_workspace_name,
        },
        registry::{WidgetRegistration, WidgetRegistry, WidgetRegistryError},
        services::{
            AccountState, CatalogState, HostActions, InstrumentPickerPurpose,
            InstrumentPickerRequest, LanguageState, PickerHandle, ServiceMap, WidgetDefaultsStore,
            WidgetHost,
        },
        status::{FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState, WidgetSurface},
        warm_cache::{WarmKey, WarmPayload, WorkspaceWarmCache},
    };
}
