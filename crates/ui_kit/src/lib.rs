pub mod controls;
pub mod finance;
pub mod kit;
pub mod theme;

pub mod prelude {
    pub use crate::{
        controls::{
            AlertBanner, AlertTone, Badge, BadgeTone, Button, ButtonTone, CheckState, Checkbox,
            ColorPicker, ColorSwatch, Combobox, ContextMenu, Dialog, IconButton, MarkdownView,
            MenuItem, MenuTone, NumericInput, Popover, ProgressBar, RadioGroup, RadioOption,
            RatioBar, ScrollArea, ScrollAreaHandle, SegmentedControl, SegmentedOption, Select,
            SelectOption, Slider, Spinner, SplitOrientation, SplitPane, Switch, TabBar, TabItem,
            TabStyle, TextInput, ToastItem, ToastStack, Tooltip, TreeItem, TreeView, VirtualList,
            VirtualListModel,
        },
        finance::{
            ArcGauge, CandlestickChartView, ColumnAlign, DataGrid, DataGridModel, DataGridRowKind,
            DepthChartView, DepthPoint, DepthRow, DepthSide, FeedStatus, FeedStatusPill,
            GridColumn, MetricTile, NiceScale, NumericText, OhlcBar, PlotRect, PlotTooltipLine,
            PlotTooltipPlacement, PriceDelta, SortClickCallback, SortDirection, Sparkline,
            TickerStat, TickerStrip, TreemapHoverCallback, TreemapItem, TreemapLayoutRect,
            TreemapTone, TreemapView, compute_nice_scale, compute_treemap_layout,
            mount_clamped_tooltip, push_horizontal_grid, push_vertical_crosshair,
        },
        kit::{
            CanvasRoot, EmptyState, GlassOverlay, GlassPanel, Icon, IconName, InteractiveState,
            NumericParts, OverlayDirection, OverlayTransition, PanelHeader, Separator, Skeleton,
            SunkenBox, UiContext, attach_button_motion, attach_input_motion, attach_row_motion,
            attach_swatch_motion, format_compact_volume, format_funding_rate, format_percent,
            format_price, format_quantity_split, format_signed_delta, split_trailing_zeros,
            wire_click_handler,
        },
        theme::{
            Appearance, ChartGlowTokens, ControlSize, Density, DensityMetrics, GlassParams,
            GlassRestraint, MarketColorScheme, MotionTokens, OPTICAL_LIGHT_ANGLE_DEG,
            ObsidianPalette, RadiusTokens, SpacingTokens, SurfaceRole, TextRole, Theme,
            ThemeConfig, ThemeSignal, TypeSpec, TypographyTokens, apca_lc, blend_over,
            relative_luminance, wcag_contrast_ratio,
        },
    };
}
