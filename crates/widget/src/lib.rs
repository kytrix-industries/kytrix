pub mod async_bridge;
pub mod contract;
pub mod descriptor;
pub mod follow;
pub mod header;
pub mod identity;
pub mod instrument_tabs;
pub mod pane;
pub mod persistence;
pub mod registry;
pub mod services;
pub mod status;
pub mod tab_strip;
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
            DetachDragRequest, DetachDragSink, DetachMode, DetachPreview, DetachProbe,
            DetachedItem, Widget, WidgetContext, WidgetInit, WidgetOutbox,
        },
        descriptor::{
            DEFAULT_PANE_MIN_HEIGHT, DEFAULT_PANE_MIN_WIDTH, InstrumentCapabilitySpec,
            InstrumentKindFilter, InstrumentRole, WidgetCategory, WidgetDescriptor,
        },
        follow::{
            FollowBroadcast, FollowGroupBadgeColors, FollowMissingTabPolicy, FollowOutcome,
            InstrumentFollowHub, follow_group_colors, follow_group_icon, follow_group_label,
        },
        header::{
            PaneHeaderSlots, mount_leading_header, mount_split_header, mount_trailing_header,
        },
        identity::{
            FollowGroup, InvalidWidgetId, PaneId, SplitId, TabId, WidgetId, WidgetInstanceId,
            WorkspaceId,
        },
        instrument_tabs::{
            DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
            InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
        },
        pane::{
            CLOSE_DURATION_S, CachedDropPane, ChromeAction, DockZone, DragOrigin,
            DropPreviewOverlay, DropTarget, FLOATING_DRAG_Z_INDEX, FLOATING_PANE_OPACITY,
            FLOATING_TAB_OPACITY, GalleryOverlay, GalleryPhase, GalleryStateSnapshot,
            OPEN_DURATION_S, PANE_ENTER_DURATION_S, PANE_ENTER_SCALE_FROM, PANE_EXIT_DURATION_S,
            PANE_EXIT_SCALE_TO, PANE_POPOVER_Z_INDEX, PaneChrome, PaneChromeNodes, PaneClosePhase,
            PaneDragController, PaneDragPhase, PaneDragStateSnapshot, PaneEnterPhase,
            PaneLifecycleSnapshot, ParentSplitInfo, SPLIT_ENTER_REVEAL_THRESHOLD_T, SplitAnimKind,
            SplitNode, SplitPlacement, SplitSide, SplitTree, StageEnv, WorkspaceManager,
            WorkspaceStage,
        },
        persistence::{
            PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
            WORKSPACES_SCHEMA_VERSION, WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry,
            WorkspaceLayout, WorkspaceLoadResult, WorkspaceNameError, WorkspaceRecovery,
            WorkspaceStore, WorkspaceStoreError, WorkspacesDocument, decode_or_default,
            load_or_recover, save_atomic, validate_workspace_name,
        },
        registry::{WidgetRegistration, WidgetRegistry, WidgetRegistryError},
        services::{
            AccountState, CatalogState, HostActions, InstrumentPickerPurpose,
            InstrumentPickerRequest, LanguageState, PickerHandle, ServiceMap, WidgetDefaultsStore,
            WidgetHost,
        },
        status::{FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState, WidgetSurface},
        tab_strip::{
            PaneTabItem, PaneTabStrip, PaneTabStripConfig, TabInlineAction, TabStripEvent,
        },
        warm_cache::{WarmKey, WarmPayload, WorkspaceWarmCache},
    };
}
