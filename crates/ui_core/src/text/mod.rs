pub mod atlas;
pub mod cache;
pub mod edit;
pub mod fast_digits;
pub mod raster;
pub mod shape;
pub mod style;

pub use atlas::{AtlasDirtyRect, AtlasEntry, AtlasKind, GlyphAtlas};
pub use cache::{
    CaretAffinity, FontKey, LayoutCacheKey, LineLayoutCache, ShapedCluster, ShapedGlyph,
    ShapedLine, ShapedParagraph, ShapedRun, TextHitResult,
};
pub use edit::{Selection, TextBuffer, TextEditor, TextInputFilter};
pub use raster::{GlyphKey, GlyphPixelFormat, GlyphRasterizer, RasterMode, RasterizedGlyph};
pub use shape::TextShaper;
pub use style::{
    TextAlign, TextContent, TextDecoration, TextOverflow, TextSpan, TextStore, TextStyle, TextWrap,
};
