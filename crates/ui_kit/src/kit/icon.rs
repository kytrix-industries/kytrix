use std::sync::{Arc, OnceLock, RwLock};

use ahash::AHashMap;
use ui_core::{
    color::Color,
    math::{LogicalPx, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId},
    style::LayoutStyle,
    tree::NodeId,
};

use crate::kit::UiContext;

const ICON_RESOURCE_ID_BASE: u32 = 0xFF00_0000;
const RASTER_CACHE_LIMIT: usize = 1024;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconName {
    ChevronDown = 0,
    ChevronUp = 1,
    ChevronLeft = 2,
    ChevronRight = 3,
    Check = 4,
    Minus = 5,
    Plus = 6,
    Close = 7,
    Search = 8,
    Filter = 9,
    Sliders = 10,
    SortAsc = 11,
    SortDesc = 12,
    ArrowUp = 13,
    ArrowDown = 14,
    Refresh = 15,
    Copy = 16,
    Pin = 17,
    Lock = 18,
    Unlock = 19,
    Eye = 20,
    EyeOff = 21,
    AlertTriangle = 22,
    Info = 23,
    CheckCircle = 24,
    XCircle = 25,
    Settings = 26,
    Bell = 27,
    Maximize = 28,
    Minimize = 29,
    ExternalLink = 30,
    MoreHorizontal = 31,
    MoreVertical = 32,
    Terminal = 33,
    Sun = 34,
    Moon = 35,
    VolumeOn = 36,
    VolumeOff = 37,
    Trash = 38,
    Repeat = 39,
    Play = 40,
    Globe = 41,
    Grid = 42,
    Table = 43,
    Layers = 44,
    Wallet = 45,
    Calendar = 46,
    Activity = 47,
    Flame = 48,
    Compass = 49,
    Clock = 50,
    FilterOff = 51,
    ArrowLeft = 52,
    Link = 53,
}

impl IconName {
    pub const ALL: [Self; 54] = [
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::Check,
        Self::Minus,
        Self::Plus,
        Self::Close,
        Self::Search,
        Self::Filter,
        Self::Sliders,
        Self::SortAsc,
        Self::SortDesc,
        Self::ArrowUp,
        Self::ArrowDown,
        Self::Refresh,
        Self::Copy,
        Self::Pin,
        Self::Lock,
        Self::Unlock,
        Self::Eye,
        Self::EyeOff,
        Self::AlertTriangle,
        Self::Info,
        Self::CheckCircle,
        Self::XCircle,
        Self::Settings,
        Self::Bell,
        Self::Maximize,
        Self::Minimize,
        Self::ExternalLink,
        Self::MoreHorizontal,
        Self::MoreVertical,
        Self::Terminal,
        Self::Sun,
        Self::Moon,
        Self::VolumeOn,
        Self::VolumeOff,
        Self::Trash,
        Self::Repeat,
        Self::Play,
        Self::Globe,
        Self::Grid,
        Self::Table,
        Self::Layers,
        Self::Wallet,
        Self::Calendar,
        Self::Activity,
        Self::Flame,
        Self::Compass,
        Self::Clock,
        Self::FilterOff,
        Self::ArrowLeft,
        Self::Link,
    ];

    pub const fn resource_id(self) -> ResourceId {
        ResourceId(ICON_RESOURCE_ID_BASE | (self as u32))
    }

    pub const fn svg_source(self) -> &'static str {
        match self {
            Self::ChevronDown => {
                include_str!("../../assets/phosphor-icons/assets/regular/caret-down.svg")
            }
            Self::ChevronUp => {
                include_str!("../../assets/phosphor-icons/assets/regular/caret-up.svg")
            }
            Self::ChevronLeft => {
                include_str!("../../assets/phosphor-icons/assets/regular/caret-left.svg")
            }
            Self::ChevronRight => {
                include_str!("../../assets/phosphor-icons/assets/regular/caret-right.svg")
            }
            Self::Check => include_str!("../../assets/phosphor-icons/assets/regular/check.svg"),
            Self::Minus => include_str!("../../assets/phosphor-icons/assets/regular/minus.svg"),
            Self::Plus => include_str!("../../assets/phosphor-icons/assets/regular/plus.svg"),
            Self::Close => include_str!("../../assets/phosphor-icons/assets/regular/x.svg"),
            Self::Search => {
                include_str!("../../assets/phosphor-icons/assets/regular/magnifying-glass.svg")
            }
            Self::Filter => include_str!("../../assets/phosphor-icons/assets/regular/funnel.svg"),
            Self::Sliders => {
                include_str!("../../assets/phosphor-icons/assets/regular/sliders-horizontal.svg")
            }
            Self::SortAsc => {
                include_str!("../../assets/phosphor-icons/assets/regular/sort-ascending.svg")
            }
            Self::SortDesc => {
                include_str!("../../assets/phosphor-icons/assets/regular/sort-descending.svg")
            }
            Self::ArrowUp => {
                include_str!("../../assets/phosphor-icons/assets/regular/arrow-up.svg")
            }
            Self::ArrowDown => {
                include_str!("../../assets/phosphor-icons/assets/regular/arrow-down.svg")
            }
            Self::Refresh => {
                include_str!("../../assets/phosphor-icons/assets/regular/arrows-clockwise.svg")
            }
            Self::Copy => include_str!("../../assets/phosphor-icons/assets/regular/copy.svg"),
            Self::Pin => include_str!("../../assets/phosphor-icons/assets/regular/push-pin.svg"),
            Self::Lock => include_str!("../../assets/phosphor-icons/assets/regular/lock.svg"),
            Self::Unlock => {
                include_str!("../../assets/phosphor-icons/assets/regular/lock-open.svg")
            }
            Self::Eye => include_str!("../../assets/phosphor-icons/assets/regular/eye.svg"),
            Self::EyeOff => {
                include_str!("../../assets/phosphor-icons/assets/regular/eye-slash.svg")
            }
            Self::AlertTriangle => {
                include_str!("../../assets/phosphor-icons/assets/regular/warning.svg")
            }
            Self::Info => include_str!("../../assets/phosphor-icons/assets/regular/info.svg"),
            Self::CheckCircle => {
                include_str!("../../assets/phosphor-icons/assets/regular/check-circle.svg")
            }
            Self::XCircle => {
                include_str!("../../assets/phosphor-icons/assets/regular/x-circle.svg")
            }
            Self::Settings => {
                include_str!("../../assets/phosphor-icons/assets/regular/gear-six.svg")
            }
            Self::Bell => include_str!("../../assets/phosphor-icons/assets/regular/bell.svg"),
            Self::Maximize => include_str!("../../assets/phosphor-icons/assets/regular/square.svg"),
            Self::Minimize => include_str!("../../assets/phosphor-icons/assets/regular/minus.svg"),
            Self::ExternalLink => {
                include_str!("../../assets/phosphor-icons/assets/regular/arrow-square-out.svg")
            }
            Self::MoreHorizontal => {
                include_str!("../../assets/phosphor-icons/assets/regular/dots-three.svg")
            }
            Self::MoreVertical => {
                include_str!("../../assets/phosphor-icons/assets/regular/dots-three-vertical.svg")
            }
            Self::Terminal => {
                include_str!("../../assets/phosphor-icons/assets/regular/terminal.svg")
            }
            Self::Sun => include_str!("../../assets/phosphor-icons/assets/regular/sun.svg"),
            Self::Moon => include_str!("../../assets/phosphor-icons/assets/regular/moon.svg"),
            Self::VolumeOn => {
                include_str!("../../assets/phosphor-icons/assets/regular/speaker-high.svg")
            }
            Self::VolumeOff => {
                include_str!("../../assets/phosphor-icons/assets/regular/speaker-slash.svg")
            }
            Self::Trash => include_str!("../../assets/phosphor-icons/assets/regular/trash.svg"),
            Self::Repeat => include_str!("../../assets/phosphor-icons/assets/regular/repeat.svg"),
            Self::Play => include_str!("../../assets/phosphor-icons/assets/regular/play.svg"),
            Self::Globe => include_str!("../../assets/phosphor-icons/assets/regular/globe.svg"),
            Self::Grid => {
                include_str!("../../assets/phosphor-icons/assets/regular/squares-four.svg")
            }
            Self::Table => include_str!("../../assets/phosphor-icons/assets/regular/table.svg"),
            Self::Layers => include_str!("../../assets/phosphor-icons/assets/regular/stack.svg"),
            Self::Wallet => include_str!("../../assets/phosphor-icons/assets/regular/wallet.svg"),
            Self::Calendar => {
                include_str!("../../assets/phosphor-icons/assets/regular/calendar-dots.svg")
            }
            Self::Activity => include_str!("../../assets/phosphor-icons/assets/regular/pulse.svg"),
            Self::Flame => include_str!("../../assets/phosphor-icons/assets/regular/flame.svg"),
            Self::Compass => include_str!("../../assets/phosphor-icons/assets/regular/compass.svg"),
            Self::Clock => include_str!("../../assets/phosphor-icons/assets/regular/clock.svg"),
            Self::FilterOff => {
                include_str!("../../assets/phosphor-icons/assets/regular/funnel-x.svg")
            }
            Self::ArrowLeft => {
                include_str!("../../assets/phosphor-icons/assets/regular/arrow-left.svg")
            }
            Self::Link => include_str!("../../assets/phosphor-icons/assets/regular/link.svg"),
        }
    }
}

static PARSED_SVGS: [OnceLock<ParsedSvg>; IconName::ALL.len()] =
    [const { OnceLock::new() }; IconName::ALL.len()];

type IconRasterCache = AHashMap<(IconName, u32), Arc<DecodedImage>>;

static RASTER_CACHE: OnceLock<RwLock<IconRasterCache>> = OnceLock::new();

fn parsed_icon_svg(name: IconName) -> &'static ParsedSvg {
    PARSED_SVGS[name as usize].get_or_init(|| {
        let mut white_template = name
            .svg_source()
            .replace("fill=\"currentColor\"", "fill=\"#ffffff\"");
        if name == IconName::Check {
            white_template =
                white_template.replace("viewBox=\"0 0 256 256\"", "viewBox=\"24 28 216 216\"");
        }
        ParsedSvg::parse(white_template.as_bytes()).expect("embedded phosphor svg must parse")
    })
}

fn rasterize_icon(name: IconName, physical_px: u32) -> Arc<DecodedImage> {
    let size = physical_px.clamp(1, 1024);
    let cache = RASTER_CACHE.get_or_init(|| RwLock::new(AHashMap::with_capacity(64)));
    if let Some(hit) = cache
        .read()
        .expect("icon raster cache read lock")
        .get(&(name, size))
    {
        return Arc::clone(hit);
    }
    let decoded = Arc::new(
        parsed_icon_svg(name)
            .rasterize(size, size)
            .expect("embedded phosphor svg must rasterize"),
    );
    let mut guard = cache.write().expect("icon raster cache write lock");
    if guard.len() >= RASTER_CACHE_LIMIT {
        guard.clear();
    }
    Arc::clone(guard.entry((name, size)).or_insert(decoded))
}

#[derive(Clone, Copy, Debug)]
pub struct Icon {
    pub name: IconName,
    pub size: LogicalPx,
    pub color: Option<Color>,
}

impl Icon {
    pub const fn new(name: IconName) -> Self {
        Self {
            name,
            size: px(14.0),
            color: None,
        }
    }

    pub const fn size(mut self, size: LogicalPx) -> Self {
        self.size = size;
        self
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub fn rasterize(&self, scale: ScaleFactor) -> Arc<DecodedImage> {
        let dpr = scale.value().max(1.0);
        let px_size = (self.size.value().max(1.0) * dpr)
            .round()
            .clamp(1.0, 1024.0) as u32;
        rasterize_icon(self.name, px_size)
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let col = self.color.unwrap_or(ctx.theme.palette.text_secondary);
        let image = self.rasterize(ctx.window.scale);
        let content = ImageContent::new(self.name.resource_id(), image)
            .with_fit(ImageFit::Contain)
            .with_tint(col);
        ctx.mount_image(
            parent,
            content,
            LayoutStyle::default()
                .size(self.size, self.size)
                .flex_shrink(0.0),
            px(0.0),
        )
    }

    pub fn mount_physical_fill(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        physical_px: u32,
    ) -> NodeId {
        let col = self.color.unwrap_or(ctx.theme.palette.text_secondary);
        let image = rasterize_icon(self.name, physical_px.max(1));
        let content = ImageContent::new(self.name.resource_id(), image)
            .with_fit(ImageFit::Contain)
            .with_tint(col);
        ctx.mount_image(parent, content, LayoutStyle::default().fill(), px(0.0))
    }
}
