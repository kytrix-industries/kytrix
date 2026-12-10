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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedCluster {
    pub x: f32,
    pub advance: f32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub is_rtl: bool,
    pub is_newline: bool,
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
    pub cap_height: f32,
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
    pub ends_with_newline: bool,
    pub runs: Vec<ShapedRun>,
    pub clusters: Vec<ShapedCluster>,
}

impl ShapedLine {
    pub fn content_byte_end(&self) -> usize {
        if !self.ends_with_newline {
            return self.byte_end;
        }
        self.clusters
            .iter()
            .filter(|c| !c.is_newline)
            .map(|c| c.byte_end as usize)
            .max()
            .unwrap_or(self.byte_start)
    }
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
            let is_last = idx + 1 == self.lines.len();
            let in_range = if line.ends_with_newline {
                let content_end = line.content_byte_end();
                byte_index >= line.byte_start && byte_index <= content_end
            } else {
                match affinity {
                    CaretAffinity::Downstream => {
                        byte_index >= line.byte_start
                            && (byte_index < line.byte_end
                                || (is_last && byte_index <= line.byte_end))
                    }
                    CaretAffinity::Upstream => {
                        byte_index >= line.byte_start && byte_index <= line.byte_end
                    }
                }
            };
            if in_range {
                chosen_line = idx;
                break;
            }
        }
        let line = &self.lines[chosen_line];
        let x = cluster_x_for_byte(line, byte_index);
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
        let mut line_index = self.lines.len() - 1;
        for (idx, line) in self.lines.iter().enumerate() {
            if py < line.bottom || idx + 1 == self.lines.len() {
                line_index = idx;
                break;
            }
        }
        let line = &self.lines[line_index];
        let mut best_byte = line.byte_start;
        let mut best_affinity = CaretAffinity::Downstream;
        let mut has_content = false;
        for c in &line.clusters {
            if c.is_newline {
                continue;
            }
            has_content = true;
            let mid = c.x + c.advance * 0.5;
            if px_val < mid {
                best_byte = if c.is_rtl {
                    c.byte_end as usize
                } else {
                    c.byte_start as usize
                };
                best_affinity = CaretAffinity::Downstream;
                return TextHitResult {
                    byte_index: best_byte,
                    line_index,
                    affinity: best_affinity,
                };
            }
            best_byte = if c.is_rtl {
                c.byte_start as usize
            } else {
                c.byte_end as usize
            };
            best_affinity = CaretAffinity::Upstream;
        }
        if !has_content {
            best_byte = line.byte_start;
            best_affinity = CaretAffinity::Downstream;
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
            if line.byte_end <= lo || line.byte_start >= hi {
                continue;
            }
            let content_end = line.content_byte_end();
            let seg_start = lo.max(line.byte_start).min(content_end);
            let seg_end = hi.min(content_end).max(seg_start);
            let includes_newline =
                line.ends_with_newline && lo < line.byte_end && hi >= line.byte_end;
            if seg_start == seg_end && !includes_newline {
                continue;
            }
            let x0 = cluster_x_for_byte(line, seg_start);
            let mut x1 = cluster_x_for_byte(line, seg_end);
            if includes_newline {
                x1 += 5.0;
            }
            let left = x0.min(x1);
            let width = (x1 - x0).abs().max(2.0);
            rects.push(LogicalRect::new(
                px(left),
                px(line.top),
                px(width),
                px((line.bottom - line.top).max(1.0)),
            ));
        }
        rects
    }
}

fn cluster_x_for_byte(line: &ShapedLine, byte_index: usize) -> f32 {
    let mut x = line.x_offset;
    for c in &line.clusters {
        if c.is_newline {
            continue;
        }
        let start = c.byte_start as usize;
        let end = c.byte_end as usize;
        if byte_index <= start {
            return if c.is_rtl { c.x + c.advance } else { c.x };
        }
        if byte_index < end {
            return if c.is_rtl { c.x + c.advance } else { c.x };
        }
        x = if c.is_rtl { c.x } else { c.x + c.advance };
    }
    x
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
