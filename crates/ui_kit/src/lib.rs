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
            RatioBar, ScrollArea, SegmentedControl, SegmentedOption, Select, SelectOption, Slider,
            Spinner, SplitOrientation, SplitPane, Switch, TabBar, TabItem, TabStyle, TextInput,
            ToastItem, ToastStack, Tooltip, TreeItem, TreeView,
        },
        finance::{
            CandlestickChartView, ColumnAlign, DataGrid, DataGridModel, DepthChartView, DepthPoint,
            DepthRow, DepthSide, FeedStatus, FeedStatusPill, GridColumn, MetricTile, NumericText,
            OhlcBar, PriceDelta, SortDirection, Sparkline, TickerStat, TickerStrip,
        },
        kit::{
            CanvasRoot, EmptyState, GlassOverlay, GlassPanel, Icon, IconName, InteractiveState,
            NumericParts, PanelHeader, Separator, Skeleton, SunkenBox, UiContext,
            format_compact_volume, format_funding_rate, format_percent, format_price,
            format_quantity_split, format_signed_delta, split_trailing_zeros, wire_click_handler,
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
