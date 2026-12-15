use std::sync::{Arc, OnceLock, RwLock};

use ahash::AHashMap;
use ui::{
    color::Color,
    kit::context::UiContext,
    math::{LogicalPx, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId},
    style::LayoutStyle,
    tree::NodeId,
};

const BRAND_RESOURCE_ID_BASE: u32 = 0xFE00_0000;
const WORDMARK_ASPECT: f32 = 466.0 / 94.0;
const SMALL_SYMBOL_THRESHOLD_PX: f32 = 24.0;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrandAsset {
    Symbol = 0,
    SymbolSmall = 1,
    Wordmark = 2,
}

impl BrandAsset {
    pub const ALL: &'static [Self] = &[Self::Symbol, Self::SymbolSmall, Self::Wordmark];

    pub const fn resource_id(self) -> ResourceId {
        ResourceId(BRAND_RESOURCE_ID_BASE | (self as u32))
    }

    pub const fn svg_source(self) -> &'static str {
        match self {
            Self::Symbol => include_str!("../../../assets/branding/kytrix_symbol.svg"),
            Self::SymbolSmall => include_str!("../../../assets/branding/kytrix_symbol_small.svg"),
            Self::Wordmark => include_str!("../../../assets/branding/kytrix_wordmark.svg"),
        }
    }
}

type BrandRasterMap = AHashMap<(BrandAsset, u32, u32), Arc<DecodedImage>>;

static PARSED_SVGS: [OnceLock<ParsedSvg>; BrandAsset::ALL.len()] =
    [const { OnceLock::new() }; BrandAsset::ALL.len()];
static RASTER_CACHE: OnceLock<RwLock<BrandRasterMap>> = OnceLock::new();

fn physical_dim(logical: LogicalPx, scale: ScaleFactor) -> u32 {
    (logical.0.max(1.0) * scale.value().max(1.0))
        .round()
        .clamp(1.0, 1024.0) as u32
}

pub fn rasterize_brand(asset: BrandAsset, width_px: u32, height_px: u32) -> Arc<DecodedImage> {
    let w = width_px.clamp(1, 1024);
    let h = height_px.clamp(1, 1024);
    let cache = RASTER_CACHE.get_or_init(|| RwLock::new(AHashMap::with_capacity(12)));
    if let Some(hit) = cache.read().expect("brand cache read").get(&(asset, w, h)) {
        return Arc::clone(hit);
    }
    let parsed = PARSED_SVGS[asset as usize].get_or_init(|| {
        ParsedSvg::parse(asset.svg_source().as_bytes()).expect("embedded brand svg must parse")
    });
    let image = Arc::new(
        parsed
            .rasterize(w, h)
            .expect("embedded brand svg must rasterize"),
    );
    cache
        .write()
        .expect("brand cache write")
        .insert((asset, w, h), Arc::clone(&image));
    image
}

pub fn mount_brand_symbol(ctx: &mut UiContext<'_>, parent: NodeId, size: LogicalPx) -> NodeId {
    let asset = if size.0 <= SMALL_SYMBOL_THRESHOLD_PX {
        BrandAsset::SymbolSmall
    } else {
        BrandAsset::Symbol
    };
    let dim = physical_dim(size, ctx.window.scale());
    let image = rasterize_brand(asset, dim, dim);
    let content = ImageContent::new(asset.resource_id(), image).with_fit(ImageFit::Contain);
    ctx.mount_image(
        parent,
        content,
        LayoutStyle::default().size(size, size).flex_shrink(0.0),
        px(0.0),
    )
}

pub fn mount_brand_wordmark(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    height: LogicalPx,
    color: Color,
) -> NodeId {
    let width = px((height.0 * WORDMARK_ASPECT).round());
    let scale = ctx.window.scale();
    let image = rasterize_brand(
        BrandAsset::Wordmark,
        physical_dim(width, scale),
        physical_dim(height, scale),
    );
    let content = ImageContent::new(BrandAsset::Wordmark.resource_id(), image)
        .with_fit(ImageFit::Contain)
        .with_tint(color);
    ctx.mount_image(
        parent,
        content,
        LayoutStyle::default().size(width, height).flex_shrink(0.0),
        px(0.0),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ui::kit::icon::IconName;

    use super::{BrandAsset, rasterize_brand};

    #[test]
    fn brand_svgs_parse_rasterize_and_avoid_icon_id_collision() {
        let mut ids = HashSet::new();
        for asset in BrandAsset::ALL {
            let id = asset.resource_id();
            assert!(ids.insert(id));
            assert!(IconName::from_resource_id(id).is_none());
            let (w, h) = match asset {
                BrandAsset::Wordmark => (150, 30),
                BrandAsset::Symbol | BrandAsset::SymbolSmall => (64, 64),
            };
            let img = rasterize_brand(*asset, w, h);
            assert_eq!((img.width, img.height), (w, h));
            assert!(img.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
        }
    }
}
