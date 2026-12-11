use std::sync::{Arc, OnceLock, RwLock};

use ahash::AHashMap;
use ui_core::{
    app::Window,
    color::Color,
    math::{LogicalPx, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId},
    style::LayoutStyle,
    tree::{DirtyFlags, NodeId},
};

use crate::{kit::context::UiContext, theme::clamp_f32};

const ICON_RESOURCE_ID_BASE: u32 = 0xFF00_0000;
const RASTER_CACHE_LIMIT: usize = 1024;

macro_rules! define_icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum IconName { $($variant),* }
        impl IconName {
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];
            pub const fn resource_id(self) -> ResourceId {
                ResourceId(ICON_RESOURCE_ID_BASE | (self as u32))
            }
            pub const fn svg_source(self) -> &'static str {
                match self {
                    $(Self::$variant => include_str!(concat!("../../assets/phosphor-icons/assets/regular/", $file, ".svg"))),*
                }
            }
        }
    };
}

define_icons! {
    ChevronDown => "caret-down", ChevronUp => "caret-up", ChevronLeft => "caret-left",
    ChevronRight => "caret-right", Check => "check", Minus => "minus", Plus => "plus",
    Close => "x", Search => "magnifying-glass", Filter => "funnel",
    Sliders => "sliders-horizontal", SortAsc => "sort-ascending", SortDesc => "sort-descending",
    ArrowUp => "arrow-up", ArrowDown => "arrow-down", Refresh => "arrows-clockwise",
    Copy => "copy", Pin => "push-pin", Lock => "lock", Eye => "eye", EyeOff => "eye-slash",
    AlertTriangle => "warning", Info => "info", CheckCircle => "check-circle",
    XCircle => "x-circle", Settings => "gear-six", Bell => "bell", Maximize => "square",
    Minimize => "minus", ExternalLink => "arrow-square-out", Terminal => "terminal",
    VolumeOn => "speaker-high", VolumeOff => "speaker-slash", Trash => "trash",
    Repeat => "repeat", Play => "play", Globe => "globe", Grid => "squares-four",
    Layers => "stack", Wallet => "wallet", Calendar => "calendar-dots", Activity => "pulse",
    Flame => "flame", Compass => "compass", Clock => "clock", FilterOff => "funnel-x",
    ArrowLeft => "arrow-left", Link => "link",
}

static PARSED_SVGS: [OnceLock<ParsedSvg>; IconName::ALL.len()] =
    [const { OnceLock::new() }; IconName::ALL.len()];
static RASTER_CACHE: OnceLock<RwLock<AHashMap<(IconName, u32), Arc<DecodedImage>>>> =
    OnceLock::new();

fn rasterize_icon(name: IconName, physical_px: u32) -> Arc<DecodedImage> {
    let size = physical_px.clamp(1, 1024);
    let cache = RASTER_CACHE.get_or_init(|| RwLock::new(AHashMap::with_capacity(64)));
    if let Some(hit) = cache.read().expect("icon cache read").get(&(name, size)) {
        return Arc::clone(hit);
    }
    let parsed = PARSED_SVGS[name as usize].get_or_init(|| {
        let mut tpl = name
            .svg_source()
            .replace("fill=\"currentColor\"", "fill=\"#ffffff\"");
        if name == IconName::Check {
            tpl = tpl.replace("viewBox=\"0 0 256 256\"", "viewBox=\"24 28 216 216\"");
        }
        ParsedSvg::parse(tpl.as_bytes()).expect("embedded phosphor svg must parse")
    });
    let decoded = Arc::new(
        parsed
            .rasterize(size, size)
            .expect("embedded phosphor svg must rasterize"),
    );
    let mut guard = cache.write().expect("icon cache write");
    if guard.len() >= RASTER_CACHE_LIMIT {
        guard.clear();
    }
    Arc::clone(guard.entry((name, size)).or_insert(decoded))
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct Icon { size: LogicalPx = px(14.0), color: Option<Color> = None }
    const new(name: IconName => name: IconName = name)
    setters { const size: LogicalPx; const_some color: Color; }
}

impl Icon {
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
        let img = self.rasterize(ctx.window.scale);
        self.mount_sized(
            ctx,
            parent,
            img,
            LayoutStyle::default()
                .size(self.size, self.size)
                .flex_shrink(0.0),
        )
    }
    pub(crate) fn mount_physical_fill(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        physical_px: u32,
    ) -> NodeId {
        let img = rasterize_icon(self.name, physical_px.max(1));
        self.mount_sized(ctx, parent, img, LayoutStyle::default().fill())
    }
    pub fn update_node(&self, window: &mut Window, node: NodeId, fallback_color: Color) {
        if !window.tree.is_alive(node) {
            return;
        }
        let img = self.rasterize(window.scale);
        let content = ImageContent::new(self.name.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(self.color.unwrap_or(fallback_color));
        window.images.insert(node, content);
        window.tree.mark_dirty(node, DirtyFlags::PAINT);
    }
}
