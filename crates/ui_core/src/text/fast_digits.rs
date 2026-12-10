use ahash::AHashMap;
use parley::FontData;
use smol_str::SmolStr;

use crate::{
    color::Color,
    style::FontSlant,
    text::cache::{FontKey, ShapedCluster, ShapedGlyph, ShapedLine, ShapedParagraph, ShapedRun},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FastFontTableKey {
    pub font_family: SmolStr,
    pub size_q: u16,
    pub line_height_q: u16,
    pub weight: u16,
    pub slant: FontSlant,
    pub tabular_nums: bool,
}

#[derive(Clone, Copy, Debug)]
struct AsciiGlyphEntry {
    glyph_id: u16,
    advance: f32,
}

#[derive(Clone)]
pub struct FastAsciiTable {
    pub font_data: FontData,
    pub font_key: FontKey,
    pub font_size: f32,
    pub ascent: f32,
    pub descent: f32,
    pub cap_height: f32,
    pub line_height: f32,
    pub skew_deg: f32,
    pub tabular_digit_advance: f32,
    entries: [Option<AsciiGlyphEntry>; 95],
}

impl FastAsciiTable {
    pub fn build(
        font_data: FontData,
        font_size: f32,
        line_height_mult: f32,
        tabular_nums: bool,
        skew_deg: f32,
    ) -> Option<Self> {
        let font_ref =
            swash::FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)?;
        let charmap = font_ref.charmap();
        let metrics = font_ref.metrics(&[]);
        let units = metrics.units_per_em.max(1) as f32;
        let scale = font_size / units;
        let glyph_metrics = font_ref.glyph_metrics(&[]).scale(font_size);

        let mut entries = [None; 95];
        let mut max_digit_adv = 0.0f32;
        for byte in 0x20u8..=0x7Eu8 {
            let gid = charmap.map(byte as char);
            if gid == 0 && byte != b' ' {
                continue;
            }
            let adv = glyph_metrics.advance_width(gid);
            if byte.is_ascii_digit() {
                max_digit_adv = max_digit_adv.max(adv);
            }
            entries[(byte - 0x20) as usize] = Some(AsciiGlyphEntry {
                glyph_id: gid,
                advance: adv,
            });
        }
        let ascent = (metrics.ascent * scale).max(font_size * 0.75);
        let descent = (metrics.descent * scale).abs().max(font_size * 0.2);
        let cap_height = if metrics.cap_height > 0.0 {
            metrics.cap_height * scale
        } else {
            font_size * 0.7
        };
        let leading = (metrics.leading * scale).max(0.0);
        let natural = ascent + descent + leading;
        let line_height = (font_size * line_height_mult).max(natural);
        let font_key = FontKey {
            blob_id: font_data.data.id(),
            face_index: font_data.index,
        };
        Some(Self {
            font_data,
            font_key,
            font_size,
            ascent,
            descent,
            cap_height,
            line_height,
            skew_deg,
            tabular_digit_advance: if tabular_nums { max_digit_adv } else { 0.0 },
            entries,
        })
    }

    pub fn can_shape(&self, text: &str) -> bool {
        if text.is_empty() {
            return true;
        }
        for b in text.bytes() {
            if !(0x20..=0x7E).contains(&b) {
                return false;
            }
            if self.entries[(b - 0x20) as usize].is_none() {
                return false;
            }
        }
        true
    }

    pub fn shape_single_line(
        &self,
        text: &str,
        color: Color,
        letter_spacing: f32,
        wrap_limit: Option<f32>,
        align_width: Option<f32>,
        align_factor: f32,
    ) -> Option<ShapedParagraph> {
        if !self.can_shape(text) {
            return None;
        }
        let mut glyphs = Vec::with_capacity(text.len());
        let mut clusters = Vec::with_capacity(text.len());
        let mut pen_x = 0.0f32;
        for (byte_idx, b) in text.bytes().enumerate() {
            let entry = self.entries[(b - 0x20) as usize]?;
            let advance = if self.tabular_digit_advance > 0.0 && b.is_ascii_digit() {
                self.tabular_digit_advance
            } else {
                entry.advance
            };
            let x_offset = if self.tabular_digit_advance > 0.0 && b.is_ascii_digit() {
                (self.tabular_digit_advance - entry.advance) * 0.5
            } else {
                0.0
            };
            let step = advance + letter_spacing;
            glyphs.push(ShapedGlyph {
                glyph_id: entry.glyph_id,
                x: pen_x + x_offset,
                y: 0.0,
                advance: step,
                byte_start: byte_idx as u32,
                byte_end: (byte_idx + 1) as u32,
            });
            clusters.push(ShapedCluster {
                x: pen_x,
                advance: step,
                byte_start: byte_idx as u32,
                byte_end: (byte_idx + 1) as u32,
                is_rtl: false,
                is_newline: false,
            });
            pen_x += step;
        }
        if let Some(limit) = wrap_limit
            && pen_x > limit + 0.01
        {
            return None;
        }
        let line_width = pen_x;
        let container_w = align_width.unwrap_or(line_width).max(line_width);
        let align_offset = ((container_w - line_width) * align_factor).max(0.0);
        if align_offset > 0.0 {
            for g in &mut glyphs {
                g.x += align_offset;
            }
            for c in &mut clusters {
                c.x += align_offset;
            }
        }
        let baseline =
            self.ascent + (self.line_height - (self.ascent + self.descent)).max(0.0) * 0.5;
        let run = ShapedRun {
            font_data: self.font_data.clone(),
            font_key: self.font_key,
            font_size: self.font_size,
            color,
            skew_deg: self.skew_deg,
            underline: false,
            strikethrough: false,
            baseline,
            ascent: self.ascent,
            descent: self.descent,
            cap_height: self.cap_height,
            x_start: align_offset,
            advance: line_width,
            glyphs,
        };
        let line = ShapedLine {
            byte_start: 0,
            byte_end: text.len(),
            top: 0.0,
            bottom: self.line_height,
            baseline,
            width: line_width,
            x_offset: align_offset,
            ends_with_newline: false,
            runs: vec![run],
            clusters,
        };
        Some(ShapedParagraph {
            width: line_width,
            height: self.line_height,
            lines: vec![line],
            used_fast_path: true,
        })
    }
}

#[derive(Default)]
pub struct FastAsciiCache {
    tables: AHashMap<FastFontTableKey, Option<FastAsciiTable>>,
}

impl FastAsciiCache {
    pub fn new() -> Self {
        Self {
            tables: AHashMap::with_capacity(32),
        }
    }

    pub fn get(&self, key: &FastFontTableKey) -> Option<&Option<FastAsciiTable>> {
        self.tables.get(key)
    }

    pub fn insert(&mut self, key: FastFontTableKey, table: Option<FastAsciiTable>) {
        if self.tables.len() >= 128 {
            self.tables.clear();
        }
        self.tables.insert(key, table);
    }

    pub fn len(&self) -> usize {
        self.tables.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }
}
