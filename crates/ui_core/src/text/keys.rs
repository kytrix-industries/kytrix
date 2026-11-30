use core::hash::{Hash, Hasher};

use ahash::AHasher;

use super::{ResolvedTextStyle, TextContent, TextDecoration, TextOverflow};
use crate::math::{DevicePixelRatio, LogicalPx};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ShapeKey {
    text_hash: u64,
    shaping_style_hash: u64,
    font_stack_version: u32,
    locale_hash: u32,
    text_len: u32,
    parley_only: bool,
}

impl ShapeKey {
    pub(crate) fn new(content: &TextContent, font_stack_version: u32) -> Self {
        Self::with_parley_only(content, font_stack_version, false)
    }

    pub(crate) fn parley_only(content: &TextContent, font_stack_version: u32) -> Self {
        Self::with_parley_only(content, font_stack_version, true)
    }

    fn with_parley_only(content: &TextContent, font_stack_version: u32, parley_only: bool) -> Self {
        let mut text_hasher = AHasher::default();
        content.text.as_bytes().hash(&mut text_hasher);
        let style = ResolvedTextStyle::resolve(&content.style);
        let mut style_hasher = AHasher::default();
        hash_shaping_style(&style, &mut style_hasher);
        content.runs().len().hash(&mut style_hasher);
        for run in content.runs() {
            run.range.start.hash(&mut style_hasher);
            run.range.end.hash(&mut style_hasher);
            hash_shaping_style(&style.resolve_run(&run.style), &mut style_hasher);
        }
        content.normalized_runs().hash(&mut style_hasher);
        for inline in content.inline_boxes.iter() {
            inline.id.hash(&mut style_hasher);
            inline.index.hash(&mut style_hasher);
            inline.size.width.value().to_bits().hash(&mut style_hasher);
            inline.size.height.value().to_bits().hash(&mut style_hasher);
            inline
                .baseline
                .map(|baseline| baseline.value().to_bits())
                .hash(&mut style_hasher);
            (inline.align as u8).hash(&mut style_hasher);
        }
        Self {
            text_hash: text_hasher.finish(),
            shaping_style_hash: style_hasher.finish(),
            font_stack_version,
            locale_hash: locale_hash(&style),
            text_len: content.text.len() as u32,
            parley_only,
        }
    }
}

fn hash_shaping_style(style: &ResolvedTextStyle, hasher: &mut AHasher) {
    style.family().hash(hasher);
    style.size.value().to_bits().hash(hasher);
    style.weight.hash(hasher);
    (style.slant as u8).hash(hasher);
    style.line_height.map(f32::to_bits).hash(hasher);
    style.letter_spacing.value().to_bits().hash(hasher);
    style
        .word_spacing()
        .map(|value| value.value().to_bits())
        .hash(hasher);
    style.stretch().hash(hasher);
    style.locale().hash(hasher);
    style
        .font_features()
        .map(|features| features.as_slice())
        .hash(hasher);
    match style.font_variations() {
        Some(variations) => {
            variations.len().hash(hasher);
            for variation in variations.iter() {
                variation.tag.hash(hasher);
                variation.value.to_bits().hash(hasher);
            }
        }
        None => Option::<u8>::None.hash(hasher),
    }
    style.line_break().map(|kind| kind as u8).hash(hasher);
    (style.wrap as u8).hash(hasher);
    (style.direction as u8).hash(hasher);
    (style.overflow as u8).hash(hasher);
    style.max_lines.hash(hasher);
    match style.background() {
        Some(background) => {
            true.hash(hasher);
            background.corner_radius.value().to_bits().hash(hasher);
            background.padding_x.value().to_bits().hash(hasher);
        }
        None => false.hash(hasher),
    }
    hash_decoration_geometry(style.decorations().underline, hasher);
    hash_decoration_geometry(style.decorations().strikethrough, hasher);
}

fn hash_decoration_geometry(decoration: Option<TextDecoration>, hasher: &mut AHasher) {
    match decoration {
        Some(decoration) => {
            true.hash(hasher);
            decoration.thickness.value().to_bits().hash(hasher);
        }
        None => false.hash(hasher),
    }
}

fn locale_hash(style: &ResolvedTextStyle) -> u32 {
    let mut hasher = AHasher::default();
    style.locale().hash(&mut hasher);
    let value = hasher.finish();
    ((value >> 32) as u32) ^ (value as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayoutKey {
    shape: ShapeKey,
    width_bits: u32,
    ellipsis: bool,
    max_lines: u16,
    align: u8,
    wrap: u8,
    direction: u8,
}

impl LayoutKey {
    pub(crate) fn shape(self) -> ShapeKey {
        self.shape
    }

    pub(crate) fn new(shape: ShapeKey, width: LogicalPx, style: &ResolvedTextStyle) -> Self {
        Self {
            shape,
            width_bits: width.value().to_bits(),
            ellipsis: style.overflow() == TextOverflow::Ellipsis,
            max_lines: style.max_lines,
            align: style.alignment as u8,
            wrap: style.wrap as u8,
            direction: style.direction as u8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphDataKey {
    layout: LayoutKey,
    subpixel: u8,
    ppem_bits: u32,
    scale_bits: u32,
}

impl GlyphDataKey {
    pub(crate) fn new(
        layout: LayoutKey,
        scale: DevicePixelRatio,
        size: LogicalPx,
        subpixel: u8,
    ) -> Self {
        Self {
            layout,
            subpixel,
            ppem_bits: scale.to_physical(size).value().to_bits(),
            scale_bits: scale.factor().to_bits(),
        }
    }
}

#[cfg(test)]
mod tests {
    use core::mem::size_of;

    use super::{GlyphDataKey, LayoutKey, ShapeKey};
    use crate::{
        math::{DevicePixelRatio, LogicalSize, px},
        paint::color::Color,
        text::{
            InlineAlign, InlineBoxSpec, TextAlign, TextBackground, TextContent, TextDirection,
            TextFeature, TextFontVariation, TextLineBreak, TextOverflow, TextRun, TextStylePatch,
            TextWrap,
        },
    };

    fn resolved(content: &crate::text::TextContent) -> crate::text::ResolvedTextStyle {
        crate::text::ResolvedTextStyle::new(&content.style, content.runs())
    }

    #[test]
    fn keys_fit_the_budgeted_layout() {
        assert_eq!(size_of::<ShapeKey>(), 32);
        assert_eq!(size_of::<LayoutKey>(), 48);
        assert_eq!(size_of::<GlyphDataKey>(), 64);
    }

    #[test]
    fn shape_key_distinguishes_stack_version() {
        let content = TextContent::new("hello", TextStylePatch::new(px(16.0)));
        let base = ShapeKey::new(&content, 1);

        assert_eq!(base, ShapeKey::new(&content, 1));
        assert_ne!(base, ShapeKey::new(&content, 2));
        assert_ne!(base, ShapeKey::parley_only(&content, 1));
    }

    #[test]
    fn shape_key_ignores_colors_and_alignment() {
        use crate::text::TextAlign;

        let base = TextContent::new("1,234.56", TextStylePatch::new(px(13.0)));
        let red = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_color(Color::Srgb {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                alpha: 1.0,
            }),
        );
        let centered = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_alignment(TextAlign::Center),
        );

        assert_eq!(ShapeKey::new(&base, 1), ShapeKey::new(&red, 1));
        assert_eq!(ShapeKey::new(&base, 1), ShapeKey::new(&centered, 1));
        assert!(resolved(&base).same_shaping_inputs(&resolved(&red)));
        assert!(resolved(&base).same_shaping_inputs(&resolved(&centered)));
    }

    #[test]
    fn shape_key_distinguishes_shaping_inputs() {
        let base = TextContent::new("1,234.56", TextStylePatch::new(px(13.0)));
        let locale = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_locale("zh-Hans"),
        );
        let stretched =
            TextContent::new("1,234.56", TextStylePatch::new(px(13.0)).with_stretch(80));
        let spaced = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_word_spacing(px(2.0)),
        );
        let line_break = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_line_break(TextLineBreak::Loose),
        );
        let variations = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0))
                .with_font_variations([TextFontVariation::new(*b"wght", 700.0)]),
        );
        let features = TextContent::new(
            "12345",
            TextStylePatch::new(px(13.0)).with_font_features([TextFeature::TABULAR_NUMBERS]),
        );
        let family = TextContent::new(
            "1,234.56",
            TextStylePatch::new(px(13.0)).with_family("Segoe UI"),
        );

        let base_key = ShapeKey::new(&base, 1);
        for (name, content) in [
            ("locale", &locale),
            ("stretch", &stretched),
            ("word_spacing", &spaced),
            ("line_break", &line_break),
            ("font_variations", &variations),
            ("family", &family),
        ] {
            assert_ne!(
                base_key,
                ShapeKey::new(content, 1),
                "{name} 必须参与形状缓存键"
            );
            assert!(
                !resolved(&base).same_shaping_inputs(&resolved(content)),
                "{name} 必须让命中判据失配"
            );
        }
        assert_ne!(
            ShapeKey::new(&TextContent::new("12345", TextStylePatch::new(px(13.0))), 1),
            ShapeKey::new(&features, 1),
            "font_features 必须参与形状缓存键"
        );
    }

    #[test]
    fn shape_key_distinguishes_inline_boxes() {
        let spec = |id: u64, index: usize, width: crate::math::LogicalPx| InlineBoxSpec {
            id,
            index,
            size: LogicalSize::new(width, px(8.0)),
            baseline: None,
            align: InlineAlign::Baseline,
            paint: None,
        };
        let content = |boxes: &[InlineBoxSpec]| {
            TextContent::new("ab cd", TextStylePatch::new(px(16.0)))
                .with_inline_boxes(boxes.iter().copied())
        };

        let plain = ShapeKey::new(&TextContent::new("ab cd", TextStylePatch::new(px(16.0))), 1);
        let one = ShapeKey::new(&content(&[spec(1, 2, px(8.0))]), 1);
        let other_id = ShapeKey::new(&content(&[spec(2, 2, px(8.0))]), 1);
        let other_index = ShapeKey::new(&content(&[spec(1, 4, px(8.0))]), 1);
        let other_size = ShapeKey::new(&content(&[spec(1, 2, px(12.0))]), 1);
        let two = ShapeKey::new(&content(&[spec(1, 2, px(8.0)), spec(2, 4, px(8.0))]), 1);

        assert_ne!(plain, one, "有/无 inline_boxes 必须区分");
        assert_ne!(one, other_id, "id 必须参与键");
        assert_ne!(one, other_index, "index 必须参与键");
        assert_ne!(one, other_size, "size 必须参与键");
        assert_ne!(one, two, "行内盒序列必须参与键");
        assert_eq!(one, ShapeKey::new(&content(&[spec(1, 2, px(8.0))]), 1));
    }

    #[test]
    fn shape_key_distinguishes_runs_but_not_their_colors() {
        let plain = TextContent::new("abcdef", TextStylePatch::new(px(16.0)));
        let one = plain.clone().with_runs([TextRun::new(
            0..3,
            TextStylePatch::new(px(16.0)).with_weight(700),
        )]);
        let other_range = plain.clone().with_runs([TextRun::new(
            1..4,
            TextStylePatch::new(px(16.0)).with_weight(700),
        )]);
        let other_style = plain.clone().with_runs([TextRun::new(
            0..3,
            TextStylePatch::new(px(16.0)).with_weight(800),
        )]);
        let other_size = plain
            .clone()
            .with_runs([TextRun::new(0..3, TextStylePatch::new(px(18.0)))]);
        let colored = plain.clone().with_runs([TextRun::new(
            0..3,
            TextStylePatch::new(px(16.0))
                .with_weight(700)
                .with_color(Color::WHITE),
        )]);
        let decorated = plain.clone().with_runs([TextRun::new(
            0..3,
            TextStylePatch::new(px(16.0)).with_underline(px(1.0), None),
        )]);
        let two = plain.clone().with_runs([
            TextRun::new(0..3, TextStylePatch::new(px(16.0)).with_weight(700)),
            TextRun::new(3..6, TextStylePatch::new(px(16.0)).with_weight(800)),
        ]);

        let base = ShapeKey::new(&plain, 1);
        let one_key = ShapeKey::new(&one, 1);
        assert_ne!(base, one_key, "有/无 runs 必须区分");
        for (name, content) in [
            ("range", &other_range),
            ("weight", &other_style),
            ("size", &other_size),
            ("decoration", &decorated),
            ("run count", &two),
        ] {
            assert_ne!(
                one_key,
                ShapeKey::new(content, 1),
                "{name} 必须参与形状缓存键"
            );
        }
        assert_eq!(
            one_key,
            ShapeKey::new(&colored, 1),
            "run 颜色不得进入形状缓存键"
        );
        assert_ne!(
            resolved(&one),
            resolved(&colored),
            "颜色由独立的颜色签名看守"
        );
    }

    #[test]
    fn shape_key_distinguishes_decoration_sets_and_backgrounds() {
        let highlighted = TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        };
        let run = |style: TextStylePatch| {
            TextContent::new("abcdef", TextStylePatch::new(px(16.0)))
                .with_runs([TextRun::new(0..3, style)])
        };
        let underline = run(TextStylePatch::new(px(16.0)).with_underline(px(1.0), None));
        let strike = run(TextStylePatch::new(px(16.0)).with_strikethrough(px(1.0), None));
        let both = run(TextStylePatch::new(px(16.0))
            .with_underline(px(1.0), None)
            .with_strikethrough(px(1.0), None));
        let colored_line =
            run(TextStylePatch::new(px(16.0)).with_underline(px(1.0), Some(Color::WHITE)));
        let thicker_line = run(TextStylePatch::new(px(16.0)).with_underline(px(2.0), None));
        let background = run(TextStylePatch::new(px(16.0)).with_background(highlighted));
        let other_radius = run(
            TextStylePatch::new(px(16.0)).with_background(TextBackground {
                corner_radius: px(4.0),
                ..highlighted
            }),
        );
        let other_padding = run(
            TextStylePatch::new(px(16.0)).with_background(TextBackground {
                padding_x: px(4.0),
                ..highlighted
            }),
        );
        let other_fill = run(
            TextStylePatch::new(px(16.0)).with_background(TextBackground {
                color: Color::BLACK,
                ..highlighted
            }),
        );

        let underline_key = ShapeKey::new(&underline, 1);
        for (name, content) in [
            ("strike", &strike),
            ("both", &both),
            ("line thickness", &thicker_line),
            ("background", &background),
        ] {
            assert_ne!(
                underline_key,
                ShapeKey::new(content, 1),
                "{name} 必须参与形状缓存键"
            );
        }
        assert_eq!(
            underline_key,
            ShapeKey::new(&colored_line, 1),
            "装饰线颜色不得进入形状缓存键"
        );
        assert_ne!(
            resolved(&underline),
            resolved(&colored_line),
            "装饰线颜色由颜色签名看守"
        );

        let background_key = ShapeKey::new(&background, 1);
        for (name, content) in [
            ("corner radius", &other_radius),
            ("padding", &other_padding),
        ] {
            assert_ne!(
                background_key,
                ShapeKey::new(content, 1),
                "只改背景{name}也必须换键"
            );
        }
        assert_eq!(
            background_key,
            ShapeKey::new(&other_fill, 1),
            "背景填充色不得进入形状缓存键"
        );
        assert_ne!(resolved(&background), resolved(&other_fill));
    }

    #[test]
    fn shape_key_distinguishes_base_style_decorations() {
        let plain = TextContent::new("abcdef", TextStylePatch::new(px(16.0)));
        let underline = TextContent::new(
            "abcdef",
            TextStylePatch::new(px(16.0)).with_underline(px(1.0), None),
        );
        let strike = TextContent::new(
            "abcdef",
            TextStylePatch::new(px(16.0)).with_strikethrough(px(1.0), None),
        );
        let both = TextContent::new(
            "abcdef",
            TextStylePatch::new(px(16.0))
                .with_underline(px(1.0), None)
                .with_strikethrough(px(1.0), None),
        );
        let colored_line = TextContent::new(
            "abcdef",
            TextStylePatch::new(px(16.0)).with_underline(px(1.0), Some(Color::WHITE)),
        );

        let plain_key = ShapeKey::new(&plain, 1);
        for (name, content) in [
            ("underline", &underline),
            ("strikethrough", &strike),
            ("both", &both),
        ] {
            assert_ne!(
                plain_key,
                ShapeKey::new(content, 1),
                "只有基础样式{name}不同的文本也必须换形状缓存键"
            );
        }
        assert_eq!(
            ShapeKey::new(&underline, 1),
            ShapeKey::new(&colored_line, 1),
            "基础装饰线颜色不得进入形状缓存键"
        );
        assert_ne!(ShapeKey::new(&underline, 1), ShapeKey::new(&both, 1));
    }

    #[test]
    fn shape_key_distinguishes_paragraph_and_text() {
        let style = TextStylePatch::new(px(16.0));
        let a = ShapeKey::new(&TextContent::new("ab", style.clone()), 1);
        let b = ShapeKey::new(&TextContent::new("ba", style.clone()), 1);
        let wrapped = ShapeKey::new(
            &TextContent::new("ab", style.clone().with_wrap(TextWrap::NoWrap)),
            1,
        );
        let reversed = ShapeKey::new(
            &TextContent::new(
                "ab",
                style
                    .clone()
                    .with_direction(TextDirection::Rtl)
                    .with_overflow(crate::text::TextOverflow::Ellipsis, 2),
            ),
            1,
        );
        let sized = ShapeKey::new(&TextContent::new("ab", style.with_size(px(18.0))), 1);

        assert_ne!(a, b);
        assert_ne!(a, wrapped);
        assert_ne!(a, reversed);
        assert_ne!(a, sized, "字号变化必须换形状缓存键");
    }

    #[test]
    fn layout_key_distinguishes_width_without_touching_the_shape() {
        let style = TextStylePatch::new(px(16.0));
        let content = TextContent::new("hello world", style.clone());
        let shape = ShapeKey::new(&content, 1);
        let resolved = style.resolved();
        let narrow = LayoutKey::new(shape, px(100.0), &resolved);
        let wide = LayoutKey::new(shape, px(200.0), &resolved);
        let nudged = LayoutKey::new(shape, px(100.25), &resolved);

        assert_eq!(narrow, LayoutKey::new(shape, px(100.0), &resolved));
        assert_ne!(narrow, wide, "宽度变 ⇒ layout miss");
        assert_ne!(narrow, nudged, "宽度按精确 f32 位参与键（不得量化）");
        assert_eq!(
            ShapeKey::new(&content, 1),
            shape,
            "宽度不进形状键 ⇒ 宽度变仍 shape hit"
        );
    }

    #[test]
    fn layout_key_distinguishes_paragraph_attributes() {
        let shape_content = TextContent::new("hello world", TextStylePatch::new(px(16.0)));
        let shape = ShapeKey::new(&shape_content, 1);
        let style = &shape_content.style;
        let base = LayoutKey::new(shape, px(120.0), &resolved(&shape_content));
        let centered = LayoutKey::new(
            shape,
            px(120.0),
            &style.clone().with_alignment(TextAlign::Center).resolved(),
        );
        let no_wrap = LayoutKey::new(
            shape,
            px(120.0),
            &style.clone().with_wrap(TextWrap::NoWrap).resolved(),
        );
        let rtl = LayoutKey::new(
            shape,
            px(120.0),
            &style.clone().with_direction(TextDirection::Rtl).resolved(),
        );
        let ellipsized = LayoutKey::new(
            shape,
            px(120.0),
            &style
                .clone()
                .with_overflow(TextOverflow::Ellipsis, 1)
                .resolved(),
        );
        let clipped = LayoutKey::new(
            shape,
            px(120.0),
            &style
                .clone()
                .with_overflow(TextOverflow::Clip, 2)
                .resolved(),
        );

        for (name, key) in [
            ("align", centered),
            ("wrap", no_wrap),
            ("direction", rtl),
            ("overflow/max_lines", clipped),
        ] {
            assert_ne!(base, key, "{name} 必须参与布局缓存键");
        }
        assert_ne!(base, ellipsized, "省略号触发必须参与布局缓存键");
        assert_eq!(
            base,
            LayoutKey::new(shape, px(120.0), &resolved(&shape_content))
        );
    }

    #[test]
    fn glyph_key_tracks_ppem_scale_and_phase() {
        let style = TextStylePatch::new(px(16.0));
        let content = TextContent::new("hello world", style);
        let layout = LayoutKey::new(ShapeKey::new(&content, 1), px(120.0), &resolved(&content));
        let one = DevicePixelRatio::ONE;
        let two = DevicePixelRatio::new(2.0).expect("dpr");
        let base = GlyphDataKey::new(layout, one, px(16.0), 0);

        assert_eq!(base, GlyphDataKey::new(layout, one, px(16.0), 0));
        for (name, key) in [
            ("ppem", GlyphDataKey::new(layout, one, px(18.0), 0)),
            ("scale", GlyphDataKey::new(layout, two, px(16.0), 0)),
            ("subpixel", GlyphDataKey::new(layout, one, px(16.0), 1)),
        ] {
            assert_ne!(base, key, "{name} 必须参与字形解析键");
        }
    }

    #[test]
    fn color_change_misses_no_level() {
        let style = TextStylePatch::new(px(16.0));
        let plain = TextContent::new("hello world", style.clone());
        let red = TextContent::new("hello world", style.clone().with_color(Color::WHITE));
        let highlighted = TextContent::new(
            "hello world",
            style.clone().with_background(TextBackground {
                color: Color::WHITE,
                corner_radius: px(2.0),
                padding_x: px(2.0),
            }),
        );
        let other_fill = TextContent::new(
            "hello world",
            style.with_background(TextBackground {
                color: Color::BLACK,
                corner_radius: px(2.0),
                padding_x: px(2.0),
            }),
        );

        assert_eq!(ShapeKey::new(&plain, 1), ShapeKey::new(&red, 1));
        assert_eq!(
            ShapeKey::new(&highlighted, 1),
            ShapeKey::new(&other_fill, 1)
        );
        for (name, left, right) in [
            ("base color", &plain, &red),
            ("background fill", &highlighted, &other_fill),
        ] {
            let left_shape = ShapeKey::new(left, 1);
            let layout = LayoutKey::new(left_shape, px(120.0), &resolved(left));
            let control = LayoutKey::new(ShapeKey::new(right, 1), px(120.0), &resolved(right));
            assert_eq!(layout, control, "{name} 不得进入布局键");
            let one = DevicePixelRatio::ONE;
            assert_eq!(
                GlyphDataKey::new(layout, one, px(16.0), 0),
                GlyphDataKey::new(control, one, px(16.0), 0),
                "{name} 不得进入字形键"
            );
            assert_ne!(resolved(left), resolved(right), "{name} 必须被颜色签名识别");
        }
    }
}
