use std::sync::Arc;

use ahash::AHashMap;
use parley::FontData;
use smol_str::SmolStr;

use crate::{
    color::Color,
    math::{LogicalPoint, LogicalRect, px},
    style::FontSlant,
    text::style::{TextAlign, TextOverflow, TextWrap},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontKey {
    pub blob_id: u64,
    pub face_index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    pub byte_start: u32,
    pub byte_end: u32,
}

#[derive(Clone)]
pub struct ShapedRun {
    pub font_data: FontData,
    pub font_key: FontKey,
    pub font_size: f32,
    pub color: Color,
    pub skew_deg: f32,
    pub underline: bool,
    pub strikethrough: bool,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub x_start: f32,
    pub advance: f32,
    pub glyphs: Vec<ShapedGlyph>,
}

#[derive(Clone)]
pub struct ShapedLine {
    pub byte_start: usize,
    pub byte_end: usize,
    pub top: f32,
    pub bottom: f32,
    pub baseline: f32,
    pub width: f32,
    pub x_offset: f32,
    pub runs: Vec<ShapedRun>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaretAffinity {
    #[default]
    Downstream,
    Upstream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextHitResult {
    pub byte_index: usize,
    pub line_index: usize,
    pub affinity: CaretAffinity,
}

#[derive(Clone, Default)]
pub struct ShapedParagraph {
    pub width: f32,
    pub height: f32,
    pub lines: Vec<ShapedLine>,
    pub used_fast_path: bool,
}

impl ShapedParagraph {
    pub fn caret_rect(&self, byte_index: usize, affinity: CaretAffinity) -> LogicalRect {
        if self.lines.is_empty() {
            return LogicalRect::new(px(0.0), px(0.0), px(1.5), px(16.0));
        }
        let mut chosen_line = self.lines.len() - 1;
        for (idx, line) in self.lines.iter().enumerate() {
            let in_range = match affinity {
                CaretAffinity::Downstream => {
                    byte_index >= line.byte_start
                        && (byte_index < line.byte_end
                            || (idx + 1 == self.lines.len() && byte_index <= line.byte_end))
                }
                CaretAffinity::Upstream => {
                    byte_index >= line.byte_start && byte_index <= line.byte_end
                }
            };
            if in_range {
                chosen_line = idx;
                break;
            }
        }
        let line = &self.lines[chosen_line];
        let mut x = line.x_offset;
        let mut matched = false;
        'outer: for run in &line.runs {
            for g in &run.glyphs {
                let start = g.byte_start as usize;
                let end = g.byte_end as usize;
                if byte_index <= start {
                    x = g.x;
                    matched = true;
                    break 'outer;
                }
                if byte_index < end && end > start {
                    let frac = (byte_index - start) as f32 / (end - start) as f32;
                    x = g.x + g.advance * frac;
                    matched = true;
                    break 'outer;
                }
                x = g.x + g.advance;
            }
        }
        if !matched && line.runs.is_empty() {
            x = line.x_offset;
        }
        LogicalRect::new(
            px(x),
            px(line.top),
            px(1.5),
            px((line.bottom - line.top).max(1.0)),
        )
    }

    pub fn hit_test(&self, point: LogicalPoint) -> TextHitResult {
        if self.lines.is_empty() {
            return TextHitResult {
                byte_index: 0,
                line_index: 0,
                affinity: CaretAffinity::Downstream,
            };
        }
        let py = point.y.value();
        let px_val = point.x.value();
        let mut line_index = 0;
        for (idx, line) in self.lines.iter().enumerate() {
            if py < line.bottom || idx + 1 == self.lines.len() {
                line_index = idx;
                break;
            }
        }
        let line = &self.lines[line_index];
        let mut best_byte = line.byte_start;
        let mut best_affinity = CaretAffinity::Downstream;
        let mut found = false;
        for run in &line.runs {
            for g in &run.glyphs {
                let mid = g.x + g.advance * 0.5;
                if px_val < mid {
                    best_byte = g.byte_start as usize;
                    best_affinity = CaretAffinity::Downstream;
                    found = true;
                    break;
                }
                best_byte = g.byte_end as usize;
                best_affinity = CaretAffinity::Upstream;
            }
            if found {
                break;
            }
        }
        if !found && line.runs.is_empty() {
            best_byte = line.byte_end;
        }
        TextHitResult {
            byte_index: best_byte,
            line_index,
            affinity: best_affinity,
        }
    }

    pub fn selection_rects(&self, start_byte: usize, end_byte: usize) -> Vec<LogicalRect> {
        let (lo, hi) = if start_byte <= end_byte {
            (start_byte, end_byte)
        } else {
            (end_byte, start_byte)
        };
        if lo == hi {
            return Vec::new();
        }
        let mut rects = Vec::new();
        for line in &self.lines {
            if line.byte_end < lo || line.byte_start > hi {
                continue;
            }
            let seg_start = lo.max(line.byte_start);
            let seg_end = hi.min(line.byte_end);
            if seg_start == seg_end && line.byte_end == line.byte_start {
                continue;
            }
            let mut x0 = line.x_offset;
            let mut x1 = line.x_offset + line.width;
            let mut found_start = false;
            let mut found_end = false;
            for run in &line.runs {
                for g in &run.glyphs {
                    let gs = g.byte_start as usize;
                    let ge = g.byte_end as usize;
                    if !found_start && seg_start <= gs {
                        x0 = g.x;
                        found_start = true;
                    } else if !found_start && seg_start < ge && ge > gs {
                        let frac = (seg_start - gs) as f32 / (ge - gs) as f32;
                        x0 = g.x + g.advance * frac;
                        found_start = true;
                    }
                    if !found_end && seg_end <= gs {
                        x1 = g.x;
                        found_end = true;
                    } else if !found_end && seg_end <= ge && ge > gs {
                        let frac = (seg_end - gs) as f32 / (ge - gs) as f32;
                        x1 = g.x + g.advance * frac;
                        found_end = true;
                    }
                }
            }
            let w = (x1 - x0).max(2.0);
            rects.push(LogicalRect::new(
                px(x0),
                px(line.top),
                px(w),
                px((line.bottom - line.top).max(1.0)),
            ));
        }
        rects
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutCacheKey {
    pub text: SmolStr,
    pub font_family: SmolStr,
    pub size_q: u16,
    pub weight: u16,
    pub slant: FontSlant,
    pub line_height_q: u16,
    pub letter_spacing_q: i16,
    pub color_rgba: [u8; 4],
    pub align: TextAlign,
    pub wrap: TextWrap,
    pub overflow: TextOverflow,
    pub max_lines: Option<u32>,
    pub tabular_nums: bool,
    pub max_width_q: Option<u32>,
    pub span_hash: u64,
}

#[derive(Default)]
pub struct LineLayoutCache {
    current: AHashMap<LayoutCacheKey, Arc<ShapedParagraph>>,
    previous: AHashMap<LayoutCacheKey, Arc<ShapedParagraph>>,
    max_entries: usize,
    hits: u64,
    misses: u64,
}

impl LineLayoutCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            current: AHashMap::with_capacity(256),
            previous: AHashMap::with_capacity(256),
            max_entries: max_entries.max(64),
            hits: 0,
            misses: 0,
        }
    }

    pub fn begin_frame(&mut self) {
        std::mem::swap(&mut self.current, &mut self.previous);
        self.current.clear();
    }

    pub fn get(&mut self, key: &LayoutCacheKey) -> Option<Arc<ShapedParagraph>> {
        if let Some(hit) = self.current.get(key) {
            self.hits += 1;
            return Some(Arc::clone(hit));
        }
        if let Some(hit) = self.previous.remove(key) {
            self.hits += 1;
            if self.current.len() < self.max_entries {
                self.current.insert(key.clone(), Arc::clone(&hit));
            }
            return Some(hit);
        }
        self.misses += 1;
        None
    }

    pub fn insert(&mut self, key: LayoutCacheKey, value: Arc<ShapedParagraph>) {
        if self.current.len() >= self.max_entries {
            self.current.clear();
        }
        self.current.insert(key, value);
    }

    pub fn clear(&mut self) {
        self.current.clear();
        self.previous.clear();
    }

    pub fn stats(&self) -> (u64, u64, usize) {
        (
            self.hits,
            self.misses,
            self.current.len() + self.previous.len(),
        )
    }
}
