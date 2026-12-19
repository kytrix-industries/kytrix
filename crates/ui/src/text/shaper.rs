use std::{
    borrow::Cow,
    cell::RefCell,
    hash::{Hash, Hasher},
    sync::Arc,
};

use ahash::{AHashMap, AHasher};
use parley::{
    Alignment, AlignmentOptions, FontContext, FontData, FontFamily, FontFamilyName, FontFeatures,
    FontStyle as ParleyFontStyle, FontWeight, GenericFamily, LayoutContext, LineHeight,
    OverflowWrap, PositionedLayoutItem, StyleProperty, TextWrapMode, fontique::Language,
};
use skrifa::{
    FontRef as SkrifaFontRef, MetadataProvider,
    instance::{LocationRef, NormalizedCoord as SkrifaNormalizedCoord, Size},
    metrics::{GlyphMetrics, Metrics},
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    color::Color,
    math::{LogicalPoint, LogicalPx, LogicalRect, px},
    style::{FontFamilyRole, FontSlant, InheritedStyle},
    text::edit::floor_boundary,
    tree::NodeId,
};

macro_rules! def_enums {
    ($($name:ident { $($(#[$m:meta])* $v:ident),* $(,)? })*) => {
        $(#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)] pub enum $name { $($(#[$m])* $v,)* })*
    };
}

def_enums! {
    TextAlign { #[default] Start, Center, End }
    TextWrap { NoWrap, #[default] Word, Anywhere }
    TextOverflow { #[default] Clip, Ellipsis }
}

macro_rules! def_text_style {
    ($($f:ident: $t:ty = $d:expr),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq)] pub struct TextStyle { $(pub $f: $t,)* }
        impl Default for TextStyle { fn default() -> Self { Self { $($f: $d,)* } } }
    };
}

def_text_style! {
    family_role: FontFamilyRole = FontFamilyRole::Sans,
    font_family: SmolStr = SmolStr::new_static("sans-serif"),
    font_size: LogicalPx = px(14.0),
    font_weight: u16 = 400,
    font_slant: FontSlant = FontSlant::Normal,
    line_height: f32 = 1.35,
    letter_spacing: LogicalPx = px(0.0),
    color: Color = Color::WHITE,
    align: TextAlign = TextAlign::Start,
    wrap: TextWrap = TextWrap::Word,
    overflow: TextOverflow = TextOverflow::Clip,
    max_lines: Option<u32> = None,
    tabular_nums: bool = false,
    underline: bool = false,
}

macro_rules! ts_set {
    ($($f:ident($fld:ident: $t:ty)),* $(,)?) => {
        $(pub fn $f(mut self, v: $t) -> Self { self.$fld = v; self })*
    };
}

impl TextStyle {
    pub fn from_inherited(inh: &InheritedStyle) -> Self {
        Self {
            family_role: inh.font_family_role,
            font_family: inh
                .font_family
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("sans-serif")),
            font_size: inh.font_size,
            font_weight: inh.font_weight,
            font_slant: inh.font_slant,
            line_height: inh.line_height.unwrap_or(1.35),
            letter_spacing: inh.letter_spacing,
            color: inh.foreground,
            ..Self::default()
        }
    }

    pub fn tabular(mut self) -> Self {
        self.tabular_nums = true;
        self
    }

    ts_set!(
        with_family_role(family_role: FontFamilyRole),
        with_tabular_nums(tabular_nums: bool),
        with_color(color: Color),
        with_size(font_size: LogicalPx),
        with_weight(font_weight: u16),
        with_align(align: TextAlign),
        with_wrap(wrap: TextWrap),
        with_overflow(overflow: TextOverflow),
        with_max_lines(max_lines: Option<u32>),
    );
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
    pub color: Option<Color>,
    pub font_weight: Option<u16>,
    pub font_slant: Option<FontSlant>,
    pub underline: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextContent {
    pub text: SmolStr,
    pub spans: Vec<TextSpan>,
    pub style_override: Option<TextStyle>,
    pub version: u64,
}

impl Default for TextContent {
    fn default() -> Self {
        Self {
            text: SmolStr::new_static(""),
            spans: Vec::new(),
            style_override: None,
            version: 1,
        }
    }
}

impl TextContent {
    pub fn plain(text: impl Into<SmolStr>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn styled(text: impl Into<SmolStr>, style: TextStyle) -> Self {
        Self {
            text: text.into(),
            style_override: Some(style),
            ..Self::default()
        }
    }

    pub fn set_text(&mut self, text: impl Into<SmolStr>) -> bool {
        let next = text.into();
        if self.text == next {
            return false;
        }
        self.text = next;
        self.spans.clear();
        self.version = self.version.wrapping_add(1);
        true
    }
}

#[derive(Default)]
pub struct TextStore {
    entries: AHashMap<NodeId, TextContent>,
}

impl TextStore {
    pub fn set(&mut self, node: NodeId, c: TextContent) {
        self.entries.insert(node, c);
    }

    pub fn set_plain(&mut self, node: NodeId, text: impl Into<SmolStr>) -> bool {
        self.set_plain_inner(node, text.into())
    }

    fn set_plain_inner(&mut self, node: NodeId, t: SmolStr) -> bool {
        if let Some(e) = self.entries.get_mut(&node) {
            e.set_text(t)
        } else {
            self.entries.insert(node, TextContent::plain(t));
            true
        }
    }

    pub fn get(&self, node: NodeId) -> Option<&TextContent> {
        self.entries.get(&node)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut TextContent> {
        self.entries.get_mut(&node)
    }

    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
    }
}

pub type FontKey = (u64, u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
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
    pub embolden: bool,
    pub normalized_coords: SmallVec<[i16; 4]>,
    pub underline: bool,
    pub baseline: f32,
    pub descent: f32,
    pub cap_height: f32,
    pub opt_mid: f32,
    pub has_cjk: bool,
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

    fn shift_x(&mut self, dx: f32) {
        if dx <= 0.0 {
            return;
        }
        self.x_offset += dx;
        for r in &mut self.runs {
            r.x_start += dx;
            r.glyphs.iter_mut().for_each(|g| g.x += dx);
        }
        self.clusters.iter_mut().for_each(|c| c.x += dx);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaretAffinity {
    #[default]
    Downstream,
    Upstream,
}

#[derive(Clone, Default)]
pub struct ShapedParagraph {
    pub width: f32,
    pub height: f32,
    pub lines: Vec<ShapedLine>,
    pub used_fast_path: bool,
}

impl ShapedParagraph {
    pub fn caret_rect(&self, byte: usize, aff: CaretAffinity) -> LogicalRect {
        if self.lines.is_empty() {
            return LogicalRect::new(px(0.0), px(0.0), px(1.5), px(16.0));
        }
        let last = self.lines.len() - 1;
        let idx = self
            .lines
            .iter()
            .enumerate()
            .find(|&(i, l)| {
                byte >= l.byte_start
                    && if l.ends_with_newline {
                        byte <= l.content_byte_end()
                    } else {
                        byte < l.byte_end
                            || ((i == last || aff == CaretAffinity::Upstream) && byte <= l.byte_end)
                    }
            })
            .map_or(last, |(i, _)| i);
        let l = &self.lines[idx];
        LogicalRect::new(
            px(cluster_x(l, byte)),
            px(l.top),
            px(1.5),
            px((l.bottom - l.top).max(1.0)),
        )
    }

    pub fn hit_test(&self, pt: LogicalPoint) -> (usize, CaretAffinity) {
        if self.lines.is_empty() {
            return (0, CaretAffinity::Downstream);
        }
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (x, y) = (fin(pt.x.0), fin(pt.y.0));
        let line = &self.lines[self
            .lines
            .iter()
            .position(|l| y < l.bottom)
            .unwrap_or(self.lines.len() - 1)];
        let mut best = (line.byte_start, CaretAffinity::Downstream);
        for c in line.clusters.iter().filter(|c| !c.is_newline) {
            if x < c.x + c.advance * 0.5 {
                let b = if c.is_rtl { c.byte_end } else { c.byte_start } as usize;
                return (b, CaretAffinity::Downstream);
            }
            best = (
                if c.is_rtl { c.byte_start } else { c.byte_end } as usize,
                CaretAffinity::Upstream,
            );
        }
        best
    }

    pub fn selection_rects(&self, a: usize, b: usize) -> Vec<LogicalRect> {
        let (lo, hi) = (a.min(b), a.max(b));
        if lo == hi {
            return Vec::new();
        }
        self.lines
            .iter()
            .filter_map(|l| {
                if l.byte_end <= lo || l.byte_start >= hi {
                    return None;
                }
                let ce = l.content_byte_end();
                let s0 = lo.max(l.byte_start).min(ce);
                let s1 = hi.min(ce).max(s0);
                let nl = l.ends_with_newline && lo < l.byte_end && hi >= l.byte_end;
                if s0 == s1 && !nl {
                    return None;
                }
                let (x0, x1) = (
                    cluster_x(l, s0),
                    cluster_x(l, s1) + if nl { 5.0 } else { 0.0 },
                );
                Some(LogicalRect::new(
                    px(x0.min(x1)),
                    px(l.top),
                    px((x1 - x0).abs().max(2.0)),
                    px((l.bottom - l.top).max(1.0)),
                ))
            })
            .collect()
    }
}

fn cluster_x(line: &ShapedLine, byte: usize) -> f32 {
    let (mut end_m, mut next_a, mut prev_b) = (None, None, None);
    for c in line.clusters.iter().filter(|c| !c.is_newline) {
        let (s, e) = (c.byte_start as usize, c.byte_end as usize);
        let (lead, trail) = if c.is_rtl {
            (c.x + c.advance, c.x)
        } else {
            (c.x, c.x + c.advance)
        };
        if byte >= s && byte < e {
            return lead;
        }
        if byte == e {
            end_m = Some(trail);
        }
        if s >= byte && next_a.is_none_or(|(ps, _)| s < ps) {
            next_a = Some((s, lead));
        }
        if e <= byte && prev_b.is_none_or(|(pe, _)| e >= pe) {
            prev_b = Some((e, trail));
        }
    }
    end_m
        .or_else(|| next_a.map(|(_, x)| x))
        .or_else(|| prev_b.map(|(_, x)| x))
        .unwrap_or(line.x_offset)
}

pub fn compute_box_metrics(ascent: f32, descent: f32, line_height: f32) -> (f32, f32) {
    let half_leading = (line_height - (ascent + descent)) * 0.5;
    let over = ascent + half_leading;
    let under = line_height - over;
    (over, under)
}

fn compute_font_opt_ratios(font: &FontData) -> (f32, f32) {
    let Ok(fref) = SkrifaFontRef::from_index(font.data.as_ref(), font.index) else {
        return (0.35, 0.35);
    };
    let m = Metrics::new(&fref, Size::unscaled(), LocationRef::default());
    let upem = m.units_per_em.max(1) as f32;
    let cap_mid_ratio = m
        .cap_height
        .filter(|&c| c > 0.0)
        .map_or(0.35, |c| (c * 0.5) / upem);
    let cjk_mid_ratio = fref
        .charmap()
        .map('\u{4E2D}')
        .and_then(|gid| {
            GlyphMetrics::new(&fref, Size::unscaled(), LocationRef::default()).bounds(gid)
        })
        .filter(|b| b.y_max > b.y_min)
        .map_or(cap_mid_ratio, |b| ((b.y_max + b.y_min) * 0.5) / upem);
    (cap_mid_ratio, cjk_mid_ratio)
}

pub(crate) fn is_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{2E80}'..='\u{2FFF}'
            | '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3100}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

#[derive(Clone)]
pub(crate) struct UnitGlyphMetrics {
    ascii_adv_per_px: [f32; 95],
    tab_digit_adv_per_px: f32,
    line_height_per_px: f32,
    letter_spacing_per_px: f32,
    style: TextStyle,
}

thread_local! {
    static PROBE_SHAPER: RefCell<TextShaper> = RefCell::new(TextShaper::new());
}

impl UnitGlyphMetrics {
    pub(crate) fn from_style(style: &TextStyle) -> Self {
        let mut probe_style = style.clone();
        probe_style.font_size = px(16.0);
        let primary = PROBE_SHAPER.with(|shaper| {
            let mut shaper = shaper.borrow_mut();
            let lay = shaper.build_parley("0123456789Aa", &[], &probe_style, None);
            lay.lines()
                .next()
                .and_then(|l| l.runs().next())
                .map(|r| r.font().clone())
                .expect("sans font available")
        });
        let (fs_px, base_lh, ls_px) = style_metrics(style);
        let fref = SkrifaFontRef::from_index(primary.data.as_ref(), primary.index)
            .expect("validated primary font");
        let line_height_per_px = base_lh.max(0.8);
        let (cm, gm) = (
            fref.charmap(),
            GlyphMetrics::new(&fref, Size::new(1.0), LocationRef::default()),
        );
        let (mut ascii_adv_per_px, mut max_d) = ([0.5f32; 95], 0.0f32);
        for b in 0x20u8..=0x7Eu8 {
            let adv = cm
                .map(b as char)
                .and_then(|gid| gm.advance_width(gid))
                .unwrap_or(0.5);
            if b.is_ascii_digit() {
                max_d = max_d.max(adv);
            }
            ascii_adv_per_px[(b - 0x20) as usize] = adv;
        }
        Self {
            ascii_adv_per_px,
            tab_digit_adv_per_px: if style.tabular_nums { max_d } else { 0.0 },
            line_height_per_px,
            letter_spacing_per_px: ls_px / fs_px,
            style: style.clone(),
        }
    }

    pub(crate) fn line_height_per_px(&self) -> f32 {
        self.line_height_per_px
    }

    pub(crate) fn measure_unit_width(&self, text: &str) -> f32 {
        if text.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
            let mut sum = 0.0f32;
            for b in text.bytes() {
                let adv = if self.tab_digit_adv_per_px > 0.0 && b.is_ascii_digit() {
                    self.tab_digit_adv_per_px
                } else {
                    self.ascii_adv_per_px[(b - 0x20) as usize]
                };
                sum += (adv + self.letter_spacing_per_px).max(0.0);
            }
            return sum;
        }
        let mut probe_style = self.style.clone();
        probe_style.font_size = px(16.0);
        PROBE_SHAPER.with(|shaper| {
            shaper
                .borrow_mut()
                .shape(text, &[], &probe_style, None)
                .width
                / 16.0
        })
    }

    pub(crate) fn measure_size(&self, unit_width: f32, font_size: f32) -> (f32, f32) {
        (
            unit_width * font_size + 0.5,
            self.line_height_per_px * font_size + 0.5,
        )
    }
}

type CacheFields = [u64; 6];
type CacheKey = (SmolStr, SmolStr, CacheFields);
type FastKey = (SmolStr, u64, u64);

pub(crate) fn resolve_cap_height(cap_height: f32, scale: f32, fs: f32) -> f32 {
    if cap_height > 0.0 {
        cap_height * scale
    } else {
        fs * 0.7
    }
}

pub(crate) fn as_glyph_run(
    item: PositionedLayoutItem<'_, Color>,
) -> Option<parley::GlyphRun<'_, Color>> {
    match item {
        PositionedLayoutItem::GlyphRun(gr) => Some(gr),
        PositionedLayoutItem::InlineBox(_) => None,
    }
}

#[derive(Clone)]
pub(crate) struct FastFont {
    data: FontData,
    key: FontKey,
    metrics: [f32; 7],
    embolden: bool,
    normalized_coords: SmallVec<[i16; 4]>,
}

impl FastFont {
    pub(crate) fn from_data(
        data: FontData,
        fs: f32,
        lh_mult: f32,
        skew_deg: f32,
        embolden: bool,
        normalized_coords: &[i16],
    ) -> Option<Self> {
        let fref = SkrifaFontRef::from_index(data.data.as_ref(), data.index).ok()?;
        let coords: SmallVec<[SkrifaNormalizedCoord; 4]> = normalized_coords
            .iter()
            .copied()
            .map(SkrifaNormalizedCoord::from_bits)
            .collect();
        let m = Metrics::new(&fref, Size::new(fs), LocationRef::new(&coords));
        let asc = m.ascent;
        let desc = (-m.descent).max(0.0);
        let lh = fs * lh_mult.max(0.8);
        let (over, under) = compute_box_metrics(asc, desc, lh);
        let cap = resolve_cap_height(m.cap_height.unwrap_or(0.0), 1.0, fs);
        let (cap_mid_ratio, cjk_mid_ratio) = compute_font_opt_ratios(&data);
        let key = (data.data.id(), data.index);
        Some(Self {
            data,
            key,
            metrics: [
                over,
                under,
                desc,
                cap,
                skew_deg,
                cap_mid_ratio,
                cjk_mid_ratio,
            ],
            embolden,
            normalized_coords: SmallVec::from_slice(normalized_coords),
        })
    }

    fn lookup(&self, ch: char, fs: f32) -> Option<(u16, f32)> {
        let fref = SkrifaFontRef::from_index(self.data.data.as_ref(), self.data.index)
            .expect("validated font");
        let gid = fref.charmap().map(ch)?;
        let gid_u16 = u16::try_from(gid.to_u32()).ok()?;
        if gid_u16 == 0 && ch != ' ' {
            return None;
        }
        let coords: SmallVec<[SkrifaNormalizedCoord; 4]> = self
            .normalized_coords
            .iter()
            .copied()
            .map(SkrifaNormalizedCoord::from_bits)
            .collect();
        let adv = GlyphMetrics::new(&fref, Size::new(fs), LocationRef::new(&coords))
            .advance_width(gid)?;
        Some((gid_u16, adv))
    }
}

#[derive(Clone)]
pub(crate) struct FastShaperTable {
    fonts: [Option<FastFont>; 2],
    fs: f32,
    tab_adv: f32,
    ascii: [Option<(u16, f32)>; 95],
    extra_l1: [(char, u8, u16, f32); 256],
    extra: AHashMap<char, Option<(u8, u16, f32)>>,
}

pub(crate) struct FastFontSpec {
    pub data: FontData,
    pub skew_deg: f32,
    pub embolden: bool,
    pub normalized_coords: SmallVec<[i16; 4]>,
}

impl FastShaperTable {
    pub(crate) fn build(
        primary: FastFontSpec,
        sec: Option<FastFontSpec>,
        fs: f32,
        lh: f32,
        tab: bool,
    ) -> Option<Self> {
        let f0 = FastFont::from_data(
            primary.data,
            fs,
            lh,
            primary.skew_deg,
            primary.embolden,
            &primary.normalized_coords,
        )?;
        let f1 = sec.and_then(|s| {
            FastFont::from_data(s.data, fs, lh, s.skew_deg, s.embolden, &s.normalized_coords)
        });
        let fref = SkrifaFontRef::from_index(f0.data.data.as_ref(), f0.data.index)
            .expect("validated primary font");
        let coords: SmallVec<[SkrifaNormalizedCoord; 4]> = f0
            .normalized_coords
            .iter()
            .copied()
            .map(SkrifaNormalizedCoord::from_bits)
            .collect();
        let (cm, gm) = (
            fref.charmap(),
            GlyphMetrics::new(&fref, Size::new(fs), LocationRef::new(&coords)),
        );
        let (mut ascii, mut max_d) = ([None; 95], 0.0f32);
        for b in 0x20u8..=0x7Eu8 {
            let Some(gid) = cm.map(b as char) else {
                continue;
            };
            let Ok(gid_u16) = u16::try_from(gid.to_u32()) else {
                continue;
            };
            if gid_u16 == 0 && b != b' ' {
                continue;
            }
            let Some(adv) = gm.advance_width(gid) else {
                continue;
            };
            if b.is_ascii_digit() {
                max_d = max_d.max(adv);
            }
            ascii[(b - 0x20) as usize] = Some((gid_u16, adv));
        }
        Some(Self {
            fonts: [Some(f0), f1],
            fs,
            tab_adv: if tab { max_d } else { 0.0 },
            ascii,
            extra_l1: [('\0', 0, 0, 0.0); 256],
            extra: AHashMap::new(),
        })
    }

    #[inline(always)]
    pub(crate) fn resolve_extra(&mut self, ch: char) -> Option<(u8, u16, f32)> {
        let slot = &self.extra_l1[(ch as usize) & 255];
        if slot.0 == ch {
            return Some((slot.1, slot.2, slot.3));
        }
        let found = if let Some(&c) = self.extra.get(&ch) {
            c
        } else {
            if self.extra.len() >= 4096 {
                self.extra.clear();
            }
            let fs = self.fs;
            let f = self
                .fonts
                .iter()
                .enumerate()
                .find_map(|(i, f)| f.as_ref()?.lookup(ch, fs).map(|(g, a)| (i as u8, g, a)));
            self.extra.insert(ch, f);
            f
        };
        if let Some((fi, g, a)) = found {
            self.extra_l1[(ch as usize) & 255] = (ch, fi, g, a);
        }
        found
    }

    pub(crate) fn shape_line(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        color: Color,
        ls: f32,
        wlim: Option<f32>,
        aw: Option<f32>,
        af: f32,
    ) -> Option<ShapedParagraph> {
        if !text.is_empty() && text.is_ascii() && spans.is_empty() {
            let f0 = self.fonts[0].as_ref().expect("primary font");
            let m0 = f0.metrics;
            let (max_over, max_under) = (m0[0], m0[1]);
            let bl = max_over;
            let lh = max_over + max_under;
            let n = text.len();
            let mut clusters = Vec::with_capacity(n);
            let mut glyphs = Vec::with_capacity(n);
            let mut pen = 0.0f32;
            let tab_adv = self.tab_adv;
            for (bi, &b) in text.as_bytes().iter().enumerate() {
                let idx = b.wrapping_sub(0x20) as usize;
                let (gid, adv) = *self.ascii.get(idx).and_then(Option::as_ref)?;
                let td = tab_adv > 0.0 && b.is_ascii_digit();
                let step = (if td { tab_adv } else { adv } + ls).max(0.0);
                let xoff = if td { (tab_adv - adv) * 0.5 } else { 0.0 };
                glyphs.push(ShapedGlyph {
                    glyph_id: gid,
                    x: pen + xoff,
                    y: 0.0,
                    advance: step,
                });
                clusters.push(ShapedCluster {
                    x: pen,
                    advance: step,
                    byte_start: bi as u32,
                    byte_end: (bi + 1) as u32,
                    is_rtl: false,
                    is_newline: false,
                });
                pen += step;
            }
            if wlim.is_some_and(|lim| pen > lim + 0.01) {
                return None;
            }
            let lw = pen.max(0.0);
            let mut runs = Vec::with_capacity(1);
            runs.push(ShapedRun {
                font_data: f0.data.clone(),
                font_key: f0.key,
                font_size: self.fs,
                color,
                skew_deg: m0[4],
                embolden: f0.embolden,
                normalized_coords: if f0.normalized_coords.is_empty() {
                    SmallVec::new()
                } else {
                    f0.normalized_coords.clone()
                },
                underline: false,
                baseline: bl,
                descent: m0[2],
                cap_height: m0[3],
                opt_mid: m0[5] * self.fs,
                has_cjk: false,
                x_start: 0.0,
                advance: pen,
                glyphs,
            });
            let mut line = ShapedLine {
                byte_start: 0,
                byte_end: n,
                top: 0.0,
                bottom: lh,
                baseline: bl,
                width: lw,
                x_offset: 0.0,
                ends_with_newline: false,
                runs,
                clusters,
            };
            line.shift_x(((aw.unwrap_or(lw).max(lw) - lw) * af).max(0.0));
            return Some(ShapedParagraph {
                width: lw,
                height: lh,
                lines: vec![line],
                used_fast_path: true,
            });
        }
        let mut clusters = Vec::with_capacity(text.len().min(4096));
        let mut runs: Vec<ShapedRun> = Vec::with_capacity(2);
        let (mut pen, mut cur_fi, mut cur_color) = (0.0f32, u8::MAX, color);
        let mut run_has_cjk = false;
        for (bi, ch) in text.char_indices() {
            let (fi, gid, adv, td) = if ch.is_ascii() {
                let b = ch as u8;
                if !(0x20..=0x7E).contains(&b) {
                    return None;
                }
                let (g, a) = self.ascii[(b - 0x20) as usize]?;
                (0u8, g, a, self.tab_adv > 0.0 && b.is_ascii_digit())
            } else if is_fast_extra(ch) {
                let (fi, g, a) = self.resolve_extra(ch)?;
                (fi, g, a, false)
            } else {
                return None;
            };
            let mut ch_color = color;
            if !spans.is_empty() {
                for s in spans {
                    if bi >= s.start
                        && bi < s.end
                        && let Some(c) = s.color
                    {
                        ch_color = c;
                    }
                }
            }
            let step = (if td { self.tab_adv } else { adv } + ls).max(0.0);
            let xoff = if td { (self.tab_adv - adv) * 0.5 } else { 0.0 };
            let gl = ShapedGlyph {
                glyph_id: gid,
                x: pen + xoff,
                y: 0.0,
                advance: step,
            };
            let ch_is_cjk = !ch.is_ascii() && is_cjk_char(ch);
            if fi == cur_fi
                && ch_color == cur_color
                && let Some(last) = runs.last_mut()
            {
                last.advance += step;
                last.glyphs.push(gl);
                if ch_is_cjk && !run_has_cjk {
                    run_has_cjk = true;
                    let f = self.fonts[fi as usize]
                        .as_ref()
                        .expect("resolved font slot exists");
                    last.opt_mid = f.metrics[6] * self.fs;
                    last.has_cjk = true;
                }
            } else {
                let f = self.fonts[fi as usize]
                    .as_ref()
                    .expect("resolved font slot exists");
                cur_fi = fi;
                cur_color = ch_color;
                run_has_cjk = ch_is_cjk;
                let opt_mid = if ch_is_cjk {
                    f.metrics[6] * self.fs
                } else {
                    f.metrics[5] * self.fs
                };
                let mut glyphs = Vec::with_capacity(text.len().min(32));
                glyphs.push(gl);
                runs.push(ShapedRun {
                    font_data: f.data.clone(),
                    font_key: f.key,
                    font_size: self.fs,
                    color: ch_color,
                    skew_deg: f.metrics[4],
                    embolden: f.embolden,
                    normalized_coords: if f.normalized_coords.is_empty() {
                        SmallVec::new()
                    } else {
                        f.normalized_coords.clone()
                    },
                    underline: false,
                    baseline: 0.0,
                    descent: f.metrics[2],
                    cap_height: f.metrics[3],
                    opt_mid,
                    has_cjk: ch_is_cjk,
                    x_start: pen,
                    advance: step,
                    glyphs,
                });
            }
            clusters.push(ShapedCluster {
                x: pen,
                advance: step,
                byte_start: bi as u32,
                byte_end: (bi + ch.len_utf8()) as u32,
                is_rtl: false,
                is_newline: false,
            });
            pen += step;
        }
        if wlim.is_some_and(|lim| pen > lim + 0.01) {
            return None;
        }
        let m0 = self.fonts[0].as_ref().expect("primary font").metrics;
        let (max_over, max_under) = (m0[0], m0[1]);
        let (lw, bl, lh) = (pen.max(0.0), max_over, max_over + max_under);
        runs.iter_mut().for_each(|r| r.baseline = bl);
        let mut line = ShapedLine {
            byte_start: 0,
            byte_end: text.len(),
            top: 0.0,
            bottom: lh,
            baseline: bl,
            width: lw,
            x_offset: 0.0,
            ends_with_newline: false,
            runs,
            clusters,
        };
        line.shift_x(((aw.unwrap_or(lw).max(lw) - lw) * af).max(0.0));
        Some(ShapedParagraph {
            width: lw,
            height: lh,
            lines: vec![line],
            used_fast_path: true,
        })
    }
}

fn is_fast_extra(c: char) -> bool {
    matches!(c, '\u{00B7}' | '\u{2013}' | '\u{2014}' | '\u{2022}' | '\u{3000}'..='\u{303F}' | '\u{4E00}'..='\u{9FFF}' | '\u{FF00}'..='\u{FFEF}')
}

#[derive(Default)]
pub struct TextShaper {
    parley: Option<Box<(FontContext, LayoutContext<Color>)>>,
    system_fonts_loaded: bool,
    locale: Option<Language>,
    locale_hash: u64,
    fast_tables: AHashMap<FastKey, Option<FastShaperTable>>,
    font_opt_ratios: AHashMap<FontKey, (f32, f32)>,
    cache: AHashMap<u64, (CacheKey, Arc<ShapedParagraph>)>,
}

impl TextShaper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn system_fonts_loaded(&self) -> bool {
        self.system_fonts_loaded
    }

    pub fn locale(&self) -> Option<Language> {
        self.locale
    }

    pub fn set_locale(&mut self, tag: Option<&str>) -> bool {
        let parsed = tag
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| Language::parse(s).ok());
        if self.locale == parsed {
            return false;
        }
        self.locale = parsed;
        self.locale_hash = match parsed {
            Some(lang) => {
                let mut h = AHasher::default();
                lang.hash(&mut h);
                h.finish().max(1)
            }
            None => 0,
        };
        self.cache.clear();
        self.fast_tables.clear();
        true
    }

    pub fn shape(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        max_w: Option<f32>,
    ) -> Arc<ShapedParagraph> {
        let mw = max_w.filter(|w| w.is_finite()).map(|w| w.max(0.0));
        let (fs, lh, ls) = style_metrics(style);
        let fields = build_fields(spans, style, (fs, lh, ls), mw, self.locale_hash);
        let mut h = AHasher::default();
        (text, style.font_family.as_str(), &fields).hash(&mut h);
        let hash = h.finish();
        if let Some((k, v)) = self.cache.get(&hash)
            && k.2 == fields
            && k.0.as_str() == text
            && k.1.as_str() == style.font_family.as_str()
        {
            return Arc::clone(v);
        }
        let color_only = spans
            .iter()
            .all(|s| s.font_weight.is_none() && s.font_slant.is_none() && s.underline.is_none());
        let shaped = if color_only
            && !style.underline
            && style.overflow == TextOverflow::Clip
            && style.max_lines != Some(0)
            && ls >= 0.0
            && !text.is_empty()
            && let Some(fast) = self.try_fast(text, spans, style, (fs, lh, ls), mw)
        {
            Arc::new(fast)
        } else {
            Arc::new(self.shape_parley(text, spans, style, mw))
        };
        if self.cache.len() >= 4096 {
            self.cache.clear();
        }
        self.cache.insert(
            hash,
            (
                (text.into(), style.font_family.clone(), fields),
                Arc::clone(&shaped),
            ),
        );
        shaped
    }

    fn fast_key_with_metrics(&self, style: &TextStyle, fs: f32, lh: f32) -> FastKey {
        let packed = u64::from((fs * 4.0).round() as u16)
            | (u64::from((lh * 100.0).round() as u16) << 16)
            | (u64::from(style.font_weight) << 32)
            | (u64::from(style.family_role as u8) << 48)
            | (u64::from(style.font_slant as u8) << 50)
            | (u64::from(style.tabular_nums) << 52);
        (style.font_family.clone(), packed, self.locale_hash)
    }

    #[cfg(test)]
    pub(crate) fn insert_fast_table(&mut self, style: &TextStyle, table: Option<FastShaperTable>) {
        let (fs, lh, _) = style_metrics(style);
        let fk = self.fast_key_with_metrics(style, fs, lh);
        self.fast_tables.insert(fk, table);
    }

    fn try_fast(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        (fs, lh, ls): (f32, f32, f32),
        mw: Option<f32>,
    ) -> Option<ShapedParagraph> {
        let fk = self.fast_key_with_metrics(style, fs, lh);
        if !self.fast_tables.contains_key(&fk) {
            if self.fast_tables.len() >= 128 {
                self.fast_tables.clear();
            }
            let lay = self.build_parley("0123456789Aa中", &[], style, None);
            let mut fonts = lay
                .lines()
                .next()
                .into_iter()
                .flat_map(|l| l.runs())
                .map(|r| FastFontSpec {
                    data: r.font().clone(),
                    skew_deg: r.synthesis().skew().unwrap_or(0.0),
                    embolden: r.synthesis().embolden(),
                    normalized_coords: r.normalized_coords().iter().map(|c| c.to_bits()).collect(),
                });
            let built = fonts.next().and_then(|pf| {
                let s = fonts.find(|f| f.data.data.id() != pf.data.data.id());
                FastShaperTable::build(pf, s, fs, lh.max(0.8), style.tabular_nums)
            });
            self.fast_tables.insert(fk.clone(), built);
        }
        self.fast_tables
            .get_mut(&fk)
            .expect("inserted fast table")
            .as_mut()?
            .shape_line(
                text,
                spans,
                style.color,
                ls,
                (style.wrap != TextWrap::NoWrap).then_some(mw).flatten(),
                mw,
                [0.0, 0.5, 1.0][style.align as usize],
            )
    }

    fn font_opt_ratios(&mut self, font: &FontData, key: FontKey) -> (f32, f32) {
        if let Some(&ratios) = self.font_opt_ratios.get(&key) {
            return ratios;
        }
        if self.font_opt_ratios.len() >= 256 {
            self.font_opt_ratios.clear();
        }
        let ratios = compute_font_opt_ratios(font);
        self.font_opt_ratios.insert(key, ratios);
        ratios
    }

    fn shape_parley(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        mw: Option<f32>,
    ) -> ShapedParagraph {
        let (fs, lh, _) = style_metrics(style);
        let lh = lh.max(0.8);
        if text.is_empty() || style.max_lines == Some(0) {
            return ShapedParagraph {
                width: 0.0,
                height: fs * lh,
                lines: Vec::new(),
                used_fast_path: false,
            };
        }
        let lay = self.build_parley(
            text,
            spans,
            style,
            (style.wrap != TextWrap::NoWrap).then_some(mw).flatten(),
        );
        let max_l = style.max_lines.map(|n| n as usize);
        let (mut lines, mut trunc) = (Vec::new(), false);
        for (li, line) in lay.lines().enumerate() {
            if max_l.is_some_and(|lim| li >= lim) {
                trunc = true;
                break;
            }
            let (met, tr) = (line.metrics(), line.text_range());
            let mut cx = met.offset + met.inline_min_coord;
            let clusters = line
                .runs()
                .flat_map(|r| r.visual_clusters())
                .map(|cl| {
                    let (rg, adv, x) = (cl.text_range(), cl.advance(), cx);
                    cx += adv;
                    ShapedCluster {
                        x,
                        advance: adv,
                        byte_start: rg.start as u32,
                        byte_end: rg.end as u32,
                        is_rtl: cl.is_rtl(),
                        is_newline: cl.is_hard_line_break(),
                    }
                })
                .collect();
            let runs = line
                .items()
                .filter_map(as_glyph_run)
                .map(|gr| {
                    let (run, rs) = (gr.run(), gr.style());
                    let (fd, rm) = (run.font().clone(), run.font_metrics());
                    let fk = (fd.data.id(), fd.index);
                    let mut x = gr.offset();
                    let glyphs = gr
                        .glyphs()
                        .map(|g| {
                            let sg = ShapedGlyph {
                                glyph_id: g.id as u16,
                                x: x + g.x,
                                y: g.y,
                                advance: g.advance,
                            };
                            x += g.advance;
                            sg
                        })
                        .collect();
                    let rfs = run.font_size();
                    let (cap_mid_ratio, cjk_mid_ratio) = self.font_opt_ratios(&fd, fk);
                    let has_cjk = text
                        .get(run.text_range())
                        .is_some_and(|s| s.chars().any(is_cjk_char));
                    let opt_mid = if has_cjk {
                        cjk_mid_ratio * rfs
                    } else {
                        cap_mid_ratio * rfs
                    };
                    let synthesis = run.synthesis();
                    ShapedRun {
                        cap_height: cap_mid_ratio * 2.0 * rfs,
                        opt_mid,
                        has_cjk,
                        font_data: fd,
                        font_key: fk,
                        font_size: rfs,
                        color: rs.brush,
                        skew_deg: synthesis.skew().unwrap_or(0.0),
                        embolden: synthesis.embolden(),
                        normalized_coords: run
                            .normalized_coords()
                            .iter()
                            .map(|c| c.to_bits())
                            .collect(),
                        underline: rs.underline.is_some(),
                        baseline: gr.baseline(),
                        descent: rm.descent,
                        x_start: gr.offset(),
                        advance: gr.advance(),
                        glyphs,
                    }
                })
                .collect();
            lines.push(ShapedLine {
                byte_start: tr.start,
                byte_end: tr.end,
                top: met.block_min_coord,
                bottom: met.block_max_coord,
                baseline: met.baseline,
                width: met.advance,
                x_offset: met.offset,
                ends_with_newline: text
                    .get(tr)
                    .is_some_and(|s| s.ends_with('\n') || s.ends_with('\r')),
                runs,
                clusters,
            });
        }
        let af = [0.0, 0.5, 1.0][style.align as usize];
        if style.wrap == TextWrap::NoWrap
            && af > 0.0
            && let Some(aw) = mw
        {
            lines
                .iter_mut()
                .for_each(|l| l.shift_x(((aw - l.width) * af).max(0.0)));
        }
        if style.overflow == TextOverflow::Ellipsis
            && let Some(lim) = mw
            && let Some(last) = lines.last_mut()
            && (trunc || last.width > lim)
        {
            let mut es = style.clone();
            (es.overflow, es.wrap, es.max_lines) = (TextOverflow::Clip, TextWrap::NoWrap, None);
            let mut er = self
                .shape_parley("…", &[], &es, None)
                .lines
                .into_iter()
                .next()
                .and_then(|l| l.runs.into_iter().next())
                .expect("ellipsis run");
            let (budget, mut kept, mut stopped) =
                ((lim - er.advance).max(0.0), last.x_offset, false);
            for r in &mut last.runs {
                let mut end = r.x_start;
                r.glyphs.retain(|g| {
                    let k = !stopped && (g.x - last.x_offset) + g.advance <= budget;
                    if k {
                        kept = kept.max(g.x + g.advance);
                        end = end.max(g.x + g.advance);
                    } else {
                        stopped = true;
                    }
                    k
                });
                r.advance = (end - r.x_start).max(0.0);
            }
            last.clusters
                .retain(|c| (c.x - last.x_offset) + c.advance <= budget);
            last.runs.retain(|r| !r.glyphs.is_empty());
            let dx = kept - er.x_start;
            (er.x_start, er.baseline) = (kept, last.baseline);
            er.glyphs.iter_mut().for_each(|g| g.x += dx);
            last.width = (kept - last.x_offset) + er.advance;
            last.runs.push(er);
        }
        ShapedParagraph {
            width: lines.iter().map(|l| l.width).fold(0.0f32, f32::max),
            height: lines.last().map_or(fs * lh, |l| l.bottom),
            lines,
            used_fast_path: false,
        }
    }

    fn ensure_parley(&mut self) -> &mut (FontContext, LayoutContext<Color>) {
        if self.parley.is_none() {
            let (fc, sys_loaded) = crate::text::fonts::targeted_font_context();
            self.system_fonts_loaded = sys_loaded;
            self.parley = Some(Box::new((fc, LayoutContext::new())));
        }
        self.parley.as_mut().expect("parley initialized")
    }

    fn run_parley_layout(
        p: &mut (FontContext, LayoutContext<Color>),
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        mw: Option<f32>,
        locale: Option<Language>,
    ) -> parley::Layout<Color> {
        let (fs, lh, ls) = style_metrics(style);
        let mut b = p.1.ranged_builder(&mut p.0, text, 1.0, false);
        let slant = |s: FontSlant| [ParleyFontStyle::Normal, ParleyFontStyle::Italic][s as usize];
        for prop in [
            StyleProperty::FontFamily(FontFamily::List(font_families(
                style.font_family.as_str(),
                style.family_role,
            ))),
            StyleProperty::FontSize(fs),
            StyleProperty::FontWeight(FontWeight::new(style.font_weight as f32)),
            StyleProperty::FontStyle(slant(style.font_slant)),
            StyleProperty::LineHeight(LineHeight::FontSizeRelative(lh.max(0.8))),
            StyleProperty::LetterSpacing(ls),
            StyleProperty::Locale(locale),
            StyleProperty::Brush(style.color),
            StyleProperty::Underline(style.underline),
            StyleProperty::TextWrapMode(if style.wrap == TextWrap::NoWrap {
                TextWrapMode::NoWrap
            } else {
                TextWrapMode::Wrap
            }),
        ] {
            b.push_default(prop);
        }
        if style.wrap == TextWrap::Anywhere {
            b.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        }
        if style.tabular_nums {
            b.push_default(StyleProperty::FontFeatures(FontFeatures::Source(
                Cow::Borrowed("'tnum' 1"),
            )));
        }
        for s in spans {
            let (st, en) = (floor_boundary(text, s.start), floor_boundary(text, s.end));
            if st < en {
                for prop in [
                    s.color.map(StyleProperty::Brush),
                    s.font_weight
                        .map(|w| StyleProperty::FontWeight(FontWeight::new(w as f32))),
                    s.font_slant.map(|sl| StyleProperty::FontStyle(slant(sl))),
                    s.underline.map(StyleProperty::Underline),
                ]
                .into_iter()
                .flatten()
                {
                    b.push(prop, st..en);
                }
            }
        }
        let mut lay = b.build(text);
        lay.break_all_lines(mw);
        let al = [Alignment::Start, Alignment::Center, Alignment::End][style.align as usize];
        lay.align(al, AlignmentOptions::default());
        lay
    }

    fn build_parley(
        &mut self,
        text: &str,
        spans: &[TextSpan],
        style: &TextStyle,
        mw: Option<f32>,
    ) -> parley::Layout<Color> {
        let _ = self.ensure_parley();
        let needs_custom_system = !self.system_fonts_loaded
            && is_custom_family_name(style.font_family.as_str())
            && self
                .parley
                .as_mut()
                .expect("parley")
                .0
                .collection
                .family_id(style.font_family.as_str())
                .is_none();
        if needs_custom_system {
            self.parley
                .as_mut()
                .expect("parley")
                .0
                .collection
                .load_system_fonts();
            self.system_fonts_loaded = true;
        }
        let locale = self.locale;
        let p = self.parley.as_mut().expect("parley");
        let lay = Self::run_parley_layout(p, text, spans, style, mw, locale);
        if !self.system_fonts_loaded && layout_has_missing_glyph(&lay, text) {
            p.0.collection.load_system_fonts();
            self.system_fonts_loaded = true;
            return Self::run_parley_layout(p, text, spans, style, mw, locale);
        }
        lay
    }
}

fn is_custom_family_name(primary: &str) -> bool {
    !matches!(primary, "sans-serif" | "system-ui" | "monospace" | "")
}

fn layout_has_missing_glyph(lay: &parley::Layout<Color>, text: &str) -> bool {
    for line in lay.lines() {
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let slice = text.get(cluster.text_range()).unwrap_or("");
                let has_visible = slice.chars().any(|c| !c.is_whitespace() && !c.is_control());
                if has_visible && cluster.glyphs().any(|g| g.id == 0) {
                    return true;
                }
            }
        }
    }
    false
}

fn style_metrics(s: &TextStyle) -> (f32, f32, f32) {
    let f = |v: f32, lo: f32, hi: f32, fb: f32| if v.is_finite() { v.clamp(lo, hi) } else { fb };
    (
        f(s.font_size.value(), 1.0, 1024.0, 14.0),
        f(s.line_height, 0.5, 10.0, 1.35),
        f(s.letter_spacing.value(), -256.0, 256.0, 0.0),
    )
}

#[cfg(target_os = "windows")]
const SANS_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed("Segoe UI")),
    FontFamilyName::Named(Cow::Borrowed("Microsoft YaHei UI")),
    FontFamilyName::Named(Cow::Borrowed("Segoe UI Emoji")),
    FontFamilyName::Named(Cow::Borrowed("Segoe UI Symbol")),
    FontFamilyName::Generic(GenericFamily::SansSerif),
];

#[cfg(target_os = "windows")]
const MONO_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed("Cascadia Mono")),
    FontFamilyName::Named(Cow::Borrowed("Consolas")),
    FontFamilyName::Named(Cow::Borrowed("Microsoft YaHei UI")),
    FontFamilyName::Named(Cow::Borrowed("Segoe UI Emoji")),
    FontFamilyName::Generic(GenericFamily::Monospace),
];

#[cfg(target_os = "macos")]
const SANS_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed(".AppleSystemUIFont")),
    FontFamilyName::Named(Cow::Borrowed(".SF NS")),
    FontFamilyName::Named(Cow::Borrowed("SF Pro Text")),
    FontFamilyName::Named(Cow::Borrowed("Helvetica Neue")),
    FontFamilyName::Named(Cow::Borrowed("PingFang SC")),
    FontFamilyName::Named(Cow::Borrowed("Apple Color Emoji")),
    FontFamilyName::Named(Cow::Borrowed("Apple Symbols")),
    FontFamilyName::Generic(GenericFamily::SansSerif),
];

#[cfg(target_os = "macos")]
const MONO_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed(".SF NS Mono")),
    FontFamilyName::Named(Cow::Borrowed("SF Mono")),
    FontFamilyName::Named(Cow::Borrowed("Menlo")),
    FontFamilyName::Named(Cow::Borrowed("PingFang SC")),
    FontFamilyName::Named(Cow::Borrowed("Apple Color Emoji")),
    FontFamilyName::Generic(GenericFamily::Monospace),
];

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const SANS_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed("Inter")),
    FontFamilyName::Named(Cow::Borrowed("Noto Sans")),
    FontFamilyName::Named(Cow::Borrowed("Ubuntu")),
    FontFamilyName::Named(Cow::Borrowed("Noto Sans CJK SC")),
    FontFamilyName::Named(Cow::Borrowed("Noto Color Emoji")),
    FontFamilyName::Generic(GenericFamily::SansSerif),
];

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const MONO_STACK: &[FontFamilyName<'static>] = &[
    FontFamilyName::Named(Cow::Borrowed("JetBrains Mono")),
    FontFamilyName::Named(Cow::Borrowed("Noto Sans Mono")),
    FontFamilyName::Named(Cow::Borrowed("Noto Sans CJK SC")),
    FontFamilyName::Named(Cow::Borrowed("Noto Color Emoji")),
    FontFamilyName::Generic(GenericFamily::Monospace),
];

fn font_families(primary: &str, role: FontFamilyRole) -> Cow<'static, [FontFamilyName<'static>]> {
    let stack = match role {
        FontFamilyRole::Sans => SANS_STACK,
        FontFamilyRole::Mono => MONO_STACK,
    };
    let head = match primary {
        "sans-serif" | "system-ui" | "" => return Cow::Borrowed(stack),
        "monospace" => return Cow::Borrowed(MONO_STACK),
        "serif" => FontFamilyName::Generic(GenericFamily::Serif),
        custom => FontFamilyName::Named(Cow::Owned(custom.to_owned())),
    };
    let mut out = Vec::with_capacity(stack.len() + 1);
    out.push(head);
    out.extend_from_slice(stack);
    Cow::Owned(out)
}

fn build_fields(
    spans: &[TextSpan],
    s: &TextStyle,
    (fs, lh, ls): (f32, f32, f32),
    mw: Option<f32>,
    locale_hash: u64,
) -> CacheFields {
    let span_hash = if spans.is_empty() {
        0
    } else {
        let mut h = AHasher::default();
        for sp in spans {
            (
                sp.start,
                sp.end,
                sp.font_weight,
                sp.font_slant,
                sp.underline,
                sp.color.map(Color::to_srgb_u8),
            )
                .hash(&mut h);
        }
        h.finish()
    };
    let flags = u64::from(s.font_slant as u8)
        | (u64::from(s.align as u8) << 1)
        | (u64::from(s.wrap as u8) << 3)
        | (u64::from(s.overflow as u8) << 5)
        | (u64::from(s.tabular_nums) << 6)
        | (u64::from(s.underline) << 7)
        | (u64::from(s.family_role as u8) << 8);
    let p0 = u64::from((fs * 4.0).round() as u16)
        | (u64::from(s.font_weight) << 16)
        | (u64::from((lh * 100.0).round() as u16) << 32)
        | (u64::from(((ls * 16.0).round() as i16) as u16) << 48);
    let p1 = u64::from(u32::from_ne_bytes(s.color.to_srgb_u8())) | (flags << 32);
    let p2 = s.max_lines.map_or(u64::MAX, u64::from);
    let p3 = mw.map_or(u64::MAX, |w| u64::from((w * 4.0).round() as u32));
    [p0, p1, p2, p3, span_hash, locale_hash]
}
