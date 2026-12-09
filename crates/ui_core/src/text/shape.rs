use std::{
    borrow::Cow,
    hash::{Hash, Hasher},
    sync::Arc,
};

use ahash::AHasher;
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontFeatures,
    FontStyle as ParleyFontStyle, FontWeight, GenericFamily, LayoutContext, LineHeight,
    OverflowWrap, PositionedLayoutItem, StyleProperty, TextWrapMode,
};

use crate::{
    color::Color,
    style::FontSlant,
    text::{
        cache::{
            FontKey, LayoutCacheKey, LineLayoutCache, ShapedGlyph, ShapedLine, ShapedParagraph,
            ShapedRun,
        },
        fast_digits::{FastAsciiCache, FastAsciiTable, FastFontTableKey},
        style::{TextAlign, TextOverflow, TextSpan, TextStyle, TextWrap},
    },
};

pub struct TextShaper {
    font_cx: FontContext,
    layout_cx: LayoutContext<Color>,
    fast_cache: FastAsciiCache,
    layout_cache: LineLayoutCache,
}

impl Default for TextShaper {
    fn default() -> Self {
        Self::new()
    }
}

impl TextShaper {
    pub fn new() -> Self {
        Self {
            font_cx: FontContext::new(),
            layout_cx: LayoutContext::new(),
            fast_cache: FastAsciiCache::new(),
            layout_cache: LineLayoutCache::new(4096),
        }
    }

    pub fn register_font_data(&mut self, bytes: Vec<u8>) {
        self.font_cx.collection.register_fonts(bytes.into(), None);
        self.layout_cache.clear();
    }

    pub fn begin_frame(&mut self) {
        self.layout_cache.begin_frame();
    }

    pub fn cache_stats(&self) -> (u64, u64, usize) {
        self.layout_cache.stats()
    }

    pub fn shape(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> Arc<ShapedParagraph> {
        let key = build_cache_key(text, spans, style, max_width);
        if let Some(cached) = self.layout_cache.get(&key) {
            return cached;
        }
        let shaped = if spans.is_empty()
            && !style.decoration.underline
            && !style.decoration.strikethrough
            && style.overflow == TextOverflow::Clip
            && is_fast_ascii_candidate(text)
        {
            if let Some(fast) = self.try_shape_fast_ascii(text, style, max_width) {
                Arc::new(fast)
            } else {
                Arc::new(self.shape_with_parley(text, spans, style, max_width))
            }
        } else {
            Arc::new(self.shape_with_parley(text, spans, style, max_width))
        };
        self.layout_cache.insert(key, Arc::clone(&shaped));
        shaped
    }

    fn try_shape_fast_ascii(
        &mut self,
        text: &str,
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> Option<ShapedParagraph> {
        let size_q = (style.font_size.value().max(1.0) * 4.0).round() as u16;
        let table_key = FastFontTableKey {
            font_family: style.font_family.clone(),
            size_q,
            weight: style.font_weight,
            slant: style.font_slant,
            tabular_nums: style.tabular_nums,
        };
        if self.fast_cache.get(&table_key).is_none() {
            let built = self.build_fast_table(style);
            self.fast_cache.insert(table_key.clone(), built);
        }
        let table = self.fast_cache.get(&table_key)?.as_ref()?;
        let align_factor = match style.align {
            TextAlign::Start | TextAlign::Justify => 0.0,
            TextAlign::Center => 0.5,
            TextAlign::End => 1.0,
        };
        let width_limit = if style.wrap == TextWrap::NoWrap {
            None
        } else {
            max_width
        };
        table.shape_single_line(
            text,
            style.color,
            style.letter_spacing.value(),
            width_limit,
            align_factor,
        )
    }

    fn build_fast_table(&mut self, style: &TextStyle) -> Option<FastAsciiTable> {
        let sample = "0123456789Aa";
        let layout = self.build_parley_layout(sample, &[], style, None);
        let line = layout.lines().next()?;
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(gr) = item {
                let run = gr.run();
                let font_data = run.font().clone();
                let skew_deg = run.synthesis().skew().unwrap_or(0.0);
                return FastAsciiTable::build(
                    font_data,
                    style.font_size.value().max(1.0),
                    style.line_height.max(0.8),
                    style.tabular_nums,
                    skew_deg,
                );
            }
        }
        None
    }

    fn shape_with_parley(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> ShapedParagraph {
        let effective_max_width = if style.wrap == TextWrap::NoWrap {
            None
        } else {
            max_width
        };
        let layout = self.build_parley_layout(text, spans, style, effective_max_width);
        let mut lines = Vec::new();
        let max_lines = style.max_lines.map(|n| n as usize);
        let mut truncated = false;

        for (line_idx, line) in layout.lines().enumerate() {
            if let Some(limit) = max_lines
                && line_idx >= limit
            {
                truncated = true;
                break;
            }
            let metrics = line.metrics();
            let text_range = line.text_range();
            let mut runs = Vec::new();
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                    let run = glyph_run.run();
                    let font_data = run.font().clone();
                    let font_key = FontKey {
                        blob_id: font_data.data.id(),
                        face_index: font_data.index,
                    };
                    let run_style = glyph_run.style();
                    let run_metrics = run.font_metrics();
                    let skew_deg = run.synthesis().skew().unwrap_or(0.0);
                    let mut glyphs = Vec::new();
                    let mut x_cursor = glyph_run.offset();
                    let run_start_x = x_cursor;
                    let mut byte_cursor = text_range.start as u32;
                    for g in glyph_run.glyphs() {
                        let gx = x_cursor + g.x;
                        let gy = g.y;
                        let next_byte = (byte_cursor + 1).min(text_range.end as u32);
                        glyphs.push(ShapedGlyph {
                            glyph_id: g.id as u16,
                            x: gx,
                            y: gy,
                            advance: g.advance,
                            byte_start: byte_cursor,
                            byte_end: next_byte,
                        });
                        x_cursor += g.advance;
                        byte_cursor = next_byte;
                    }
                    runs.push(ShapedRun {
                        font_data,
                        font_key,
                        font_size: run.font_size(),
                        color: run_style.brush,
                        skew_deg,
                        underline: run_style.underline.is_some(),
                        strikethrough: run_style.strikethrough.is_some(),
                        baseline: glyph_run.baseline(),
                        ascent: run_metrics.ascent,
                        descent: run_metrics.descent,
                        x_start: run_start_x,
                        advance: glyph_run.advance(),
                        glyphs,
                    });
                }
            }
            lines.push(ShapedLine {
                byte_start: text_range.start,
                byte_end: text_range.end,
                top: metrics.block_min_coord,
                bottom: metrics.block_max_coord,
                baseline: metrics.baseline,
                width: metrics.advance,
                x_offset: metrics.offset,
                runs,
            });
        }

        if style.overflow == TextOverflow::Ellipsis
            && let Some(limit_w) = max_width
            && let Some(last_line) = lines.last_mut()
            && (truncated || last_line.width > limit_w)
        {
            let ellipsis_para = self.shape_ellipsis_run(style);
            if let Some(ell_run) = ellipsis_para
                .lines
                .first()
                .and_then(|l| l.runs.first())
                .cloned()
            {
                let budget = (limit_w - ell_run.advance).max(0.0);
                let mut kept_x = last_line.x_offset;
                for run in &mut last_line.runs {
                    run.glyphs.retain(|g| {
                        let keep = (g.x - last_line.x_offset) + g.advance <= budget;
                        if keep {
                            kept_x = kept_x.max(g.x + g.advance);
                        }
                        keep
                    });
                }
                last_line.runs.retain(|r| !r.glyphs.is_empty());
                let mut shifted_ell = ell_run;
                let dx = kept_x - shifted_ell.x_start;
                shifted_ell.x_start = kept_x;
                shifted_ell.baseline = last_line.baseline;
                for g in &mut shifted_ell.glyphs {
                    g.x += dx;
                }
                last_line.width = (kept_x - last_line.x_offset) + shifted_ell.advance;
                last_line.runs.push(shifted_ell);
            }
        }

        let width = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
        let height = lines
            .last()
            .map_or(style.font_size.value() * style.line_height, |l| l.bottom);
        ShapedParagraph {
            width,
            height,
            lines,
            used_fast_path: false,
        }
    }

    fn shape_ellipsis_run(&mut self, style: &TextStyle) -> ShapedParagraph {
        let mut ell_style = style.clone();
        ell_style.overflow = TextOverflow::Clip;
        ell_style.wrap = TextWrap::NoWrap;
        ell_style.max_lines = None;
        self.shape_with_parley("…", &[], &ell_style, None)
    }

    fn build_parley_layout(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> parley::Layout<Color> {
        let families = platform_font_families(&style.font_family);
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(style.font_size.value().max(1.0)));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(
            style.font_weight as f32,
        )));
        builder.push_default(StyleProperty::FontStyle(match style.font_slant {
            FontSlant::Normal => ParleyFontStyle::Normal,
            FontSlant::Italic => ParleyFontStyle::Italic,
            FontSlant::Oblique => ParleyFontStyle::Oblique(None),
        }));
        builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
            style.line_height.max(0.8),
        )));
        builder.push_default(StyleProperty::LetterSpacing(style.letter_spacing.value()));
        builder.push_default(StyleProperty::Brush(style.color));
        builder.push_default(StyleProperty::Underline(style.decoration.underline));
        builder.push_default(StyleProperty::Strikethrough(style.decoration.strikethrough));
        if let Some(dec_color) = style.decoration.color {
            builder.push_default(StyleProperty::UnderlineBrush(Some(dec_color)));
            builder.push_default(StyleProperty::StrikethroughBrush(Some(dec_color)));
        }
        builder.push_default(StyleProperty::TextWrapMode(match style.wrap {
            TextWrap::NoWrap => TextWrapMode::NoWrap,
            TextWrap::Word | TextWrap::Anywhere => TextWrapMode::Wrap,
        }));
        if style.wrap == TextWrap::Anywhere {
            builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        }
        if style.tabular_nums {
            builder.push_default(StyleProperty::FontFeatures(FontFeatures::Source(
                Cow::Borrowed("'tnum' 1"),
            )));
        }

        let len = text.len();
        for span in spans {
            let start = span.start.min(len);
            let end = span.end.min(len);
            if start >= end {
                continue;
            }
            let range = start..end;
            if let Some(color) = span.color {
                builder.push(StyleProperty::Brush(color), range.clone());
            }
            if let Some(weight) = span.font_weight {
                builder.push(
                    StyleProperty::FontWeight(FontWeight::new(weight as f32)),
                    range.clone(),
                );
            }
            if let Some(slant) = span.font_slant {
                builder.push(
                    StyleProperty::FontStyle(match slant {
                        FontSlant::Normal => ParleyFontStyle::Normal,
                        FontSlant::Italic => ParleyFontStyle::Italic,
                        FontSlant::Oblique => ParleyFontStyle::Oblique(None),
                    }),
                    range.clone(),
                );
            }
            if let Some(u) = span.underline {
                builder.push(StyleProperty::Underline(u), range);
            }
        }

        let mut layout = builder.build(text);
        layout.break_all_lines(max_width);
        let align = match style.align {
            TextAlign::Start => Alignment::Start,
            TextAlign::Center => Alignment::Center,
            TextAlign::End => Alignment::End,
            TextAlign::Justify => Alignment::Justify,
        };
        layout.align(align, AlignmentOptions::default());
        layout
    }
}

fn platform_font_families(primary: &str) -> Vec<FontFamilyName<'static>> {
    let mut out = Vec::with_capacity(8);
    match primary {
        "sans-serif" | "system-ui" | "" => {}
        "monospace" => out.push(FontFamilyName::Generic(GenericFamily::Monospace)),
        "serif" => out.push(FontFamilyName::Generic(GenericFamily::Serif)),
        custom => out.push(FontFamilyName::Named(Cow::Owned(custom.to_owned()))),
    }
    #[cfg(target_os = "windows")]
    {
        out.push(FontFamilyName::Named(Cow::Borrowed("Segoe UI")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Microsoft YaHei UI")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Segoe UI Emoji")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Segoe UI Symbol")));
        out.push(FontFamilyName::Generic(GenericFamily::SansSerif));
    }
    #[cfg(target_os = "macos")]
    {
        out.push(FontFamilyName::Generic(GenericFamily::SystemUi));
        out.push(FontFamilyName::Named(Cow::Borrowed("PingFang SC")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Apple Color Emoji")));
        out.push(FontFamilyName::Generic(GenericFamily::SansSerif));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        out.push(FontFamilyName::Named(Cow::Borrowed("Noto Sans")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Noto Sans CJK SC")));
        out.push(FontFamilyName::Named(Cow::Borrowed("Noto Color Emoji")));
        out.push(FontFamilyName::Generic(GenericFamily::SansSerif));
    }
    out
}

fn is_fast_ascii_candidate(text: &str) -> bool {
    !text.is_empty() && text.len() <= 256 && text.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

fn build_cache_key(
    text: &str,
    spans: &[TextSpan],
    style: &TextStyle,
    max_width: Option<f32>,
) -> LayoutCacheKey {
    let mut hasher = AHasher::default();
    for s in spans {
        s.start.hash(&mut hasher);
        s.end.hash(&mut hasher);
        s.font_weight.hash(&mut hasher);
        s.font_slant.hash(&mut hasher);
        s.underline.hash(&mut hasher);
        if let Some(c) = s.color {
            c.to_srgb_u8().hash(&mut hasher);
        }
    }
    LayoutCacheKey {
        text: text.into(),
        font_family: style.font_family.clone(),
        size_q: (style.font_size.value().max(1.0) * 4.0).round() as u16,
        weight: style.font_weight,
        slant: style.font_slant,
        line_height_q: (style.line_height.max(0.5) * 100.0).round() as u16,
        letter_spacing_q: (style.letter_spacing.value() * 16.0).round() as i16,
        color_rgba: style.color.to_srgb_u8(),
        align: style.align,
        wrap: style.wrap,
        overflow: style.overflow,
        max_lines: style.max_lines,
        tabular_nums: style.tabular_nums,
        max_width_q: max_width.map(|w| (w.max(0.0) * 4.0).round() as u32),
        span_hash: hasher.finish(),
    }
}
