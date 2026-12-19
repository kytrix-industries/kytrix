use std::sync::{Arc, OnceLock, RwLock};

use ahash::AHashMap;

use crate::{
    app::Window,
    color::Color,
    kit::context::UiContext,
    math::{LogicalPx, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId},
    style::LayoutStyle,
    theme::{IconSize, clamp_f32},
    tree::NodeId,
};

const ICON_RESOURCE_ID_BASE: u32 = 0xFF00_0000;
const ICON_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

macro_rules! define_icons {
    (
        phosphor { $($p_variant:ident => $p_file:literal),* $(,)? }
        chart { $($c_variant:ident => $c_file:literal),* $(,)? }
        branding { $($b_variant:ident => $b_file:literal),* $(,)? }
    ) => {
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum IconName {
            $($p_variant,)*
            $($c_variant,)*
            $($b_variant,)*
        }
        impl IconName {
            pub const ALL: &'static [Self] = &[
                $(Self::$p_variant,)*
                $(Self::$c_variant,)*
                $(Self::$b_variant,)*
            ];
            pub const fn resource_id(self) -> ResourceId {
                ResourceId {
                    0: ICON_RESOURCE_ID_BASE | (self as u32),
                }
            }
            pub fn from_resource_id(id: ResourceId) -> Option<Self> {
                id.0.checked_sub(ICON_RESOURCE_ID_BASE)
                    .and_then(|idx| Self::ALL.get(idx as usize).copied())
            }
            pub const fn svg_source(self) -> &'static str {
                match self {
                    $(Self::$p_variant => include_str!(concat!("../../assets/phosphor-icons/assets/regular/", $p_file, ".svg")),)*
                    $(Self::$c_variant => include_str!(concat!("../../assets/chart/", $c_file, ".svg")),)*
                    $(Self::$b_variant => include_str!(concat!("../../assets/branding/", $b_file, ".svg")),)*
                }
            }
        }
    };
}

define_icons! {
    phosphor {
        ChevronDown => "caret-down", ChevronUp => "caret-up", ChevronLeft => "caret-left",
        ChevronRight => "caret-right", Check => "check", Minus => "minus", Plus => "plus",
        Close => "x", Search => "magnifying-glass", Filter => "funnel",
        Sliders => "sliders-horizontal", SortAsc => "sort-ascending", SortDesc => "sort-descending",
        ArrowUp => "arrow-up", ArrowDown => "arrow-down", Refresh => "arrows-clockwise",
        Copy => "copy", Pin => "push-pin", PinSlash => "push-pin-slash", Lock => "lock", Eye => "eye", EyeOff => "eye-slash",
        AlertTriangle => "warning", Info => "info", CheckCircle => "check-circle",
        XCircle => "x-circle", Settings => "gear", Bell => "bell", Maximize => "square",
        Restore => "copy-simple", Minimize => "minus", ExternalLink => "arrow-square-out",
        Terminal => "terminal", VolumeOn => "speaker-high", VolumeOff => "speaker-slash",
        Trash => "trash", Repeat => "repeat", Play => "play", Globe => "globe",
        Grid => "squares-four", Layers => "stack", Wallet => "wallet", Calendar => "calendar-dots",
        Activity => "pulse", Flame => "flame", Compass => "compass", Clock => "clock",
        FilterOff => "funnel-x", ArrowLeft => "arrow-left", Link => "link",
        DotsSixVertical => "dots-six-vertical",
        NumberSquareOne => "number-square-one", NumberSquareTwo => "number-square-two",
        NumberSquareThree => "number-square-three", NumberSquareFour => "number-square-four",
        NumberSquareFive => "number-square-five", NumberSquareSix => "number-square-six",
        NumberSquareSeven => "number-square-seven", NumberSquareEight => "number-square-eight",
        NumberSquareNine => "number-square-nine", SquareLogo => "square-logo",
        CirclesThreePlus => "circles-three-plus", CornersOut => "corners-out",
        CornersIn => "corners-in", SquareSplitHorizontal => "square-split-horizontal",
        ColumnsPlusRight => "columns-plus-right", ColumnsPlusLeft => "columns-plus-left",
        RowsPlusBottom => "rows-plus-bottom", RowsPlusTop => "rows-plus-top",
        LightningA => "lightning-a", Coins => "coins", CaretLineRight => "caret-line-right",
        ArrowLineUp => "arrow-line-up", ArrowLineDown => "arrow-line-down", Coin => "coin",
        PencilSimpleLine => "pencil-simple-line", Empty => "empty",
        Plug => "plug", PlugsConnected => "plugs-connected",
        WifiSlash => "wifi-slash", Network => "network",
        LinkBreak => "link-break", ArrowClockwise => "arrow-clockwise",
    }
    chart {
        ChartCandles => "candles",
        ChartHollowCandles => "hollow-candles",
        ChartOhlcBars => "ohlc-bars",
        ChartLine => "line",
        ChartStepLine => "step-line",
    }
    branding {
        BrandBinance => "binance",
        BrandOkx => "okx",
        BrandHyperliquid => "hyperliquid",
        BrandLongbridge => "longbridge",
        BrandPolymarket => "polymarket",
    }
}

struct IconLruEntry {
    image: Arc<DecodedImage>,
    last_access: u64,
}

pub(crate) struct IconRasterCache {
    entries: AHashMap<(IconName, u32), IconLruEntry>,
    used_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl IconRasterCache {
    pub(crate) fn new(budget_bytes: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(64),
            used_bytes: 0,
            budget_bytes: budget_bytes.max(1),
            clock: 0,
        }
    }
    pub(crate) fn get_or_insert(
        &mut self,
        key: (IconName, u32),
        build: &mut dyn FnMut() -> Arc<DecodedImage>,
    ) -> Arc<DecodedImage> {
        self.clock = self.clock.wrapping_add(1).max(1);
        let tick = self.clock;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_access = tick;
            return Arc::clone(&entry.image);
        }
        let image = build();
        let bytes = image.byte_len();
        self.entries.insert(
            key,
            IconLruEntry {
                image: Arc::clone(&image),
                last_access: tick,
            },
        );
        self.used_bytes += bytes;
        while self.used_bytes > self.budget_bytes && self.entries.len() > 1 {
            let vk = self
                .entries
                .iter()
                .filter(|&(&k, _)| k != key)
                .min_by_key(|(_, e)| e.last_access)
                .map(|(&k, _)| k)
                .expect("cache has victim");
            let removed = self.entries.remove(&vk).expect("victim present");
            self.used_bytes = self.used_bytes.saturating_sub(removed.image.byte_len());
        }
        image
    }
}

static PARSED_SVGS: [OnceLock<ParsedSvg>; IconName::ALL.len()] =
    [const { OnceLock::new() }; IconName::ALL.len()];
static RASTER_CACHE: OnceLock<RwLock<IconRasterCache>> = OnceLock::new();

pub(crate) fn rasterize_icon_with_budget(
    name: IconName,
    physical_px: u32,
    budget_bytes: usize,
) -> Arc<DecodedImage> {
    let size = physical_px.clamp(1, 1024);
    let cache =
        RASTER_CACHE.get_or_init(|| RwLock::new(IconRasterCache::new(ICON_CACHE_MAX_BYTES)));
    let mut guard = cache.write().expect("icon cache write");
    guard.budget_bytes = budget_bytes.max(1);
    guard.get_or_insert((name, size), &mut || {
        let parsed = PARSED_SVGS[name as usize].get_or_init(|| {
            let mut tpl = name
                .svg_source()
                .replace("fill=\"currentColor\"", "fill=\"#ffffff\"");
            if name == IconName::Check {
                tpl = tpl.replace("viewBox=\"0 0 256 256\"", "viewBox=\"24 28 216 216\"");
            }
            ParsedSvg::parse(tpl.as_bytes()).expect("embedded phosphor svg must parse")
        });
        Arc::new(
            parsed
                .rasterize(size, size)
                .expect("embedded phosphor svg must rasterize"),
        )
    })
}

pub(crate) fn rasterize_icon(name: IconName, physical_px: u32) -> Arc<DecodedImage> {
    rasterize_icon_with_budget(name, physical_px, ICON_CACHE_MAX_BYTES)
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct Icon { size: LogicalPx = px(16.0), color: Option<Color> = None }
    const new(name: IconName => name: IconName = name)
    setters { const size: LogicalPx; const_some color: Color; }
}

impl Icon {
    pub const fn icon_size(mut self, size: IconSize) -> Self {
        self.size = size.px();
        self
    }
    pub fn rasterize(&self, scale: ScaleFactor) -> Arc<DecodedImage> {
        let px_size = clamp_f32(
            (self.size.0.max(1.0) * scale.value().max(1.0)).round(),
            1.0,
            1024.0,
        ) as u32;
        rasterize_icon(self.name, px_size)
    }
    fn mount_sized(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        image: Arc<DecodedImage>,
        layout: LayoutStyle,
    ) -> NodeId {
        let content = ImageContent::new(self.name.resource_id(), image)
            .with_fit(ImageFit::Contain)
            .with_tint(self.color.unwrap_or(ctx.theme.palette.text_secondary));
        ctx.mount_image(parent, content, layout, px(0.0))
    }
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let img = self.rasterize(ctx.window.scale());
        self.mount_sized(
            ctx,
            parent,
            img,
            LayoutStyle::default()
                .size(self.size, self.size)
                .flex_shrink(0.0),
        )
    }
    pub fn update_node(&self, window: &mut Window, node: NodeId, fallback_color: Color) {
        if !window.is_alive(node) {
            return;
        }
        let img = self.rasterize(window.scale());
        let content = ImageContent::new(self.name.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(self.color.unwrap_or(fallback_color));
        window.set_image(node, content);
    }
}
