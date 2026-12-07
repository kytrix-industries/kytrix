use std::sync::Arc;

use parley::{Affinity, Cluster, Cursor, Layout};
use smallvec::SmallVec;

use super::{
    RunHeader, TextAlign, TextContent, TextDiagnostic, TextLineMetrics, TextRun,
    keys::ShapeKey,
    shape::{GlyphLayout, LayoutItem, ShapedText},
};
use crate::{
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize},
    paint::color::ColorBrush,
};

#[derive(Clone, Debug)]
pub(crate) struct Paragraph {
    pub text: core::ops::Range<usize>,
    pub top: LogicalPx,
}

impl Paragraph {
    #[must_use]
    pub(crate) fn local_byte(&self, byte: usize) -> Option<usize> {
        if self.text.contains(&byte) || byte == self.text.end {
            Some(byte - self.text.start)
        } else {
            None
        }
    }

    #[must_use]
    pub(crate) fn global_byte(&self, local: usize) -> Option<usize> {
        let global = self.text.start + local;
        (global <= self.text.end).then_some(global)
    }
}

pub(crate) fn split_paragraph_ranges(text: &str) -> SmallVec<[core::ops::Range<usize>; 1]> {
    let mut ranges: SmallVec<[core::ops::Range<usize>; 1]> = SmallVec::new();
    let mut start = 0usize;
    let mut iter = text.char_indices().peekable();
    while let Some((index, ch)) = iter.next() {
        let break_len = match ch {
            '\r' => {
                if iter.peek().is_some_and(|(_, next)| *next == '\n') {
                    iter.next();
                    2
                } else {
                    1
                }
            }
            '\n' | '\u{2028}' => ch.len_utf8(),
            _ => continue,
        };
        let end = index + break_len;
        ranges.push(start..end);
        start = end;
    }
    if start < text.len() || ranges.is_empty() {
        ranges.push(start..text.len());
    } else {
        ranges.push(text.len()..text.len());
    }
    ranges
}

pub(crate) fn paragraph_break_len(slice: &str) -> usize {
    if slice.ends_with("\r\n") {
        2
    } else if slice.ends_with('\n') || slice.ends_with('\r') {
        1
    } else if slice.ends_with('\u{2028}') {
        '\u{2028}'.len_utf8()
    } else {
        0
    }
}

pub(crate) fn paragraph_content(
    text: &str,
    base: &TextContent,
    range: &core::ops::Range<usize>,
) -> TextContent {
    let content_end = range.end - paragraph_break_len(&text[range.clone()]);
    let mut paragraph = TextContent::new(&text[range.clone()], base.style.clone());
    let runs: Vec<TextRun> = base
        .runs()
        .iter()
        .filter_map(|run| {
            let start = run.range.start.max(range.start);
            let end = run.range.end.min(range.end);
            (start < end)
                .then(|| TextRun::new(start - range.start..end - range.start, run.style.clone()))
        })
        .collect();
    if !runs.is_empty() {
        paragraph.set_runs(runs);
    }
    let inline_boxes: Vec<super::InlineBoxSpec> = base
        .inline_boxes
        .iter()
        .filter(|spec| spec.index >= range.start && spec.index <= content_end)
        .map(|spec| super::InlineBoxSpec {
            index: spec.index - range.start,
            ..*spec
        })
        .collect();
    if !inline_boxes.is_empty() {
        paragraph = paragraph.with_inline_boxes(inline_boxes);
    }
    paragraph
}

pub(crate) fn paragraph_contents(
    content: &TextContent,
) -> SmallVec<[(TextContent, core::ops::Range<usize>); 1]> {
    let text = content.text.as_str();
    let mut out: SmallVec<[(TextContent, core::ops::Range<usize>); 1]> = SmallVec::new();
    for range in split_paragraph_ranges(text) {
        out.push((paragraph_content(text, content, &range), range));
    }
    out
}

#[cfg(test)]
pub(crate) fn test_layout(text: &str, lines: &[core::ops::Range<usize>]) -> Arc<GlyphLayout> {
    use crate::{
        math::px,
        text::{ResolvedTextStyle, TextStylePatch, shape::LayoutLine},
    };

    let style: ResolvedTextStyle = TextStylePatch::new(px(16.0)).resolved();
    let shaped = Arc::new(ShapedText::blank_for_text_test(
        smol_str::SmolStr::new(text),
        style,
    ));
    let lines: Vec<LayoutLine> = lines
        .iter()
        .enumerate()
        .map(|(index, range)| LayoutLine {
            text_range: range.clone(),
            baseline: px(12.0 + index as f32 * 20.0),
            offset: px(0.0),
            line_top: px(index as f32 * 20.0),
            line_height: px(20.0),
            advance: px(10.0),
            items: Vec::new(),
            decorations: Vec::new(),
            backgrounds: Vec::new(),
            clipped: false,
        })
        .collect();
    Arc::new(GlyphLayout {
        text: smol_str::SmolStr::new(text),
        height: px(lines.len() as f32 * 20.0),
        width: px(10.0),
        first_baseline: Some(px(12.0)),
        font_stack_version: 1,
        diagnostics: Vec::new(),
        shaped,
        lines,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParagraphContentKey {
    shape: ShapeKey,
    width_bits: u32,
    align: u8,
    ppem_bits: u32,
    scale_bits: u32,
}

impl ParagraphContentKey {
    pub(crate) fn new(
        content: &TextContent,
        font_stack_version: u32,
        width: LogicalPx,
        style: &super::ResolvedTextStyle,
        scale: crate::math::DevicePixelRatio,
    ) -> Self {
        Self {
            shape: ShapeKey::new(content, font_stack_version),
            width_bits: width.value().to_bits(),
            align: style.alignment as u8,
            ppem_bits: scale.to_physical(style.size).value().to_bits(),
            scale_bits: scale.factor().to_bits(),
        }
    }
}

pub(crate) struct ParagraphLayout {
    key: ParagraphContentKey,
    layout: Arc<GlyphLayout>,
    shaped: Arc<ShapedText>,
    fallback_line_height: LogicalPx,
    empty_metrics: Option<TextLineMetrics>,
    content_len: usize,
    break_len: usize,
    trailing_line_height: LogicalPx,
    max_content: LogicalSize,
    min_content: LogicalSize,
}

impl ParagraphLayout {
    #[must_use]
    pub(crate) fn key(&self) -> ParagraphContentKey {
        self.key
    }

    #[must_use]
    pub(crate) fn layout(&self) -> &Arc<GlyphLayout> {
        &self.layout
    }

    #[must_use]
    pub(crate) fn shaped(&self) -> &Arc<ShapedText> {
        &self.shaped
    }

    #[must_use]
    pub(crate) fn fallback_line_height(&self) -> LogicalPx {
        self.fallback_line_height
    }

    #[must_use]
    pub(crate) fn empty_metrics(&self) -> Option<TextLineMetrics> {
        self.empty_metrics
    }

    #[must_use]
    pub(crate) fn content_len(&self) -> usize {
        self.content_len
    }

    #[must_use]
    pub(crate) fn break_len(&self) -> usize {
        self.break_len
    }

    #[must_use]
    pub(crate) fn trailing_line_height(&self) -> LogicalPx {
        self.trailing_line_height
    }

    #[must_use]
    pub(crate) fn max_content(&self) -> LogicalSize {
        self.max_content
    }

    #[must_use]
    pub(crate) fn min_content(&self) -> LogicalSize {
        self.min_content
    }

    #[must_use]
    pub(crate) fn line_count(&self) -> usize {
        self.layout.lines.len()
    }

    #[must_use]
    pub(crate) fn width(&self) -> LogicalPx {
        self.layout.width
    }

    #[must_use]
    pub(crate) fn height(&self) -> LogicalPx {
        self.layout.height
    }

    #[must_use]
    pub(crate) fn diagnostics(&self) -> &[TextDiagnostic] {
        &self.layout.diagnostics
    }

    fn with_broken_layout<R>(
        &self,
        width: LogicalPx,
        alignment: TextAlign,
        body: impl FnOnce(&Layout<ColorBrush>) -> R,
    ) -> Option<R> {
        self.shaped.with_broken_layout(width, alignment, body)
    }
}

pub(crate) fn layout_paragraph(
    context: &mut super::context::TextContext,
    content: &TextContent,
    width: LogicalPx,
    style: &super::ResolvedTextStyle,
    scale: crate::math::DevicePixelRatio,
) -> (ParagraphLayout, bool) {
    let (shaped, hit) = context.shape_cached(content);
    let laid = shaped.layout(width, style.alignment);
    let break_len = paragraph_break_len(content.text.as_str());
    let content_len = content.text.len() - break_len;
    let layout_width = laid.width;
    let mut lines = laid.lines;
    let trailing_line_height = if break_len > 0 {
        lines.pop().map_or(LogicalPx::ZERO, |line| line.line_height)
    } else {
        LogicalPx::ZERO
    };
    let layout_height = lines
        .iter()
        .fold(LogicalPx::ZERO, |total, line| total + line.line_height);
    let layout = Arc::new(GlyphLayout {
        text: laid.text,
        lines,
        width: layout_width,
        height: layout_height,
        first_baseline: laid.first_baseline,
        font_stack_version: laid.font_stack_version,
        diagnostics: laid.diagnostics,
        shaped: Arc::clone(&shaped),
    });
    let empty_metrics = content
        .text
        .is_empty()
        .then(|| shaped.line_metrics(width, style.alignment));
    let fallback_line_height = empty_metrics
        .map_or(style.size * style.line_height.unwrap_or(1.2), |metrics| {
            metrics.line_height
        });
    let max_content = shaped.max_content_size();
    let min_content = shaped.min_content_size();
    (
        ParagraphLayout {
            key: ParagraphContentKey::new(
                content,
                context.font_stack_version(),
                width,
                style,
                scale,
            ),
            layout,
            shaped,
            fallback_line_height,
            empty_metrics,
            content_len,
            break_len,
            trailing_line_height,
            max_content,
            min_content,
        },
        hit,
    )
}

#[derive(Clone)]
pub(crate) struct ParagraphPaint {
    pub runs: SmallVec<[RunHeader; 1]>,
    pub generation: u32,
    pub color_generation: u32,
    complete: bool,
}

impl ParagraphPaint {
    pub(crate) fn new(
        runs: SmallVec<[RunHeader; 1]>,
        generation: u32,
        color_generation: u32,
    ) -> Self {
        Self {
            runs,
            generation,
            color_generation,
            complete: true,
        }
    }

    pub(crate) fn live_in(&self, generation: u32, color_generation: u32) -> bool {
        self.complete && self.generation == generation && self.color_generation == color_generation
    }

    pub(crate) fn mark_incomplete(&mut self) {
        self.complete = false;
    }
}

#[derive(Clone)]
pub(crate) struct WholePaint {
    pub shaped: Arc<ShapedText>,
    pub painted: Option<(Arc<GlyphLayout>, SmallVec<[RunHeader; 1]>)>,
}

pub(crate) struct BlockBuilder {
    text: smol_str::SmolStr,
    laid_width: LogicalPx,
    alignment: TextAlign,
    font_stack_version: u32,
    empty_line_height: LogicalPx,
    paragraphs: SmallVec<[Paragraph; 1]>,
    layouts: SmallVec<[Arc<ParagraphLayout>; 1]>,
    paints: SmallVec<[Option<ParagraphPaint>; 1]>,
    pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    whole: Option<WholePaint>,
    extra_diagnostics: Vec<TextDiagnostic>,
    break_word: bool,
}

impl BlockBuilder {
    pub(crate) fn new(
        text: smol_str::SmolStr,
        laid_width: LogicalPx,
        alignment: TextAlign,
        font_stack_version: u32,
        empty_line_height: LogicalPx,
    ) -> Self {
        Self {
            text,
            laid_width,
            alignment,
            font_stack_version,
            empty_line_height,
            paragraphs: SmallVec::new(),
            layouts: SmallVec::new(),
            paints: SmallVec::new(),
            pages: SmallVec::new(),
            whole: None,
            extra_diagnostics: Vec::new(),
            break_word: false,
        }
    }

    pub(crate) fn break_word(&mut self, break_word: bool) {
        self.break_word = break_word;
    }

    pub(crate) fn pages(&mut self, pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>) {
        self.pages = pages;
    }

    pub(crate) fn whole(&mut self, shaped: Arc<ShapedText>) {
        self.whole = Some(WholePaint {
            shaped,
            painted: None,
        });
    }

    pub(crate) fn diagnostics(&mut self, diagnostics: Vec<TextDiagnostic>) {
        self.extra_diagnostics = diagnostics;
    }

    pub(crate) fn push(
        &mut self,
        layout: Arc<ParagraphLayout>,
        text: core::ops::Range<usize>,
        paint: Option<ParagraphPaint>,
    ) {
        self.paragraphs.push(Paragraph {
            text,
            top: LogicalPx::ZERO,
        });
        self.layouts.push(layout);
        self.paints.push(paint);
    }

    pub(crate) fn finish(mut self) -> Arc<TextBlock> {
        let mut y = LogicalPx::ZERO;
        let mut width = LogicalPx::ZERO;
        let mut max_content_width = LogicalPx::ZERO;
        let mut max_content_height = LogicalPx::ZERO;
        let mut width_top: [(LogicalPx, usize); 2] = [(LogicalPx::ZERO, usize::MAX); 2];
        let mut max_content_top: [(LogicalPx, usize); 2] = [(LogicalPx::ZERO, usize::MAX); 2];
        let mut min_content_height = LogicalPx::ZERO;
        let mut min_content_top: [(LogicalPx, usize); 2] = [(LogicalPx::ZERO, usize::MAX); 2];
        let mut first_baseline = None;
        let mut diagnostics = std::mem::take(&mut self.extra_diagnostics);
        for (index, paragraph) in self.paragraphs.iter_mut().enumerate() {
            paragraph.top = y;
            let layout = &self.layouts[index];
            let paragraph_height = paragraph_contribution_height(&self.layouts, index);
            if index == 0 {
                first_baseline = layout.layout().first_baseline;
            }
            y += paragraph_height;
            width = width.max(layout.width());
            push_top_two(&mut width_top, index, layout.width());
            let max_size = layout.max_content();
            max_content_width = max_content_width.max(max_size.width);
            push_top_two(&mut max_content_top, index, max_size.width);
            max_content_height += paragraph_max_height(&self.layouts, index);
            let min_size = layout.min_content();
            push_top_two(&mut min_content_top, index, min_size.width);
            min_content_height += paragraph_min_height(&self.layouts, index);
            diagnostics.extend_from_slice(layout.diagnostics());
        }
        if let Some(whole) = &self.whole {
            let max_size = whole.shaped.max_content_size();
            max_content_width = max_size.width;
            max_content_height = max_size.height;
            min_content_top[0] = (max_size.width, 0);
            min_content_height = max_size.height;
        }
        if self.text.is_empty() {
            y = LogicalPx::ZERO;
            max_content_height = LogicalPx::ZERO;
            min_content_height = LogicalPx::ZERO;
            if let Some(metrics) = self
                .layouts
                .first()
                .and_then(|layout| layout.empty_metrics())
            {
                self.empty_line_height = metrics.line_height;
            }
        }
        Arc::new(TextBlock {
            text: self.text,
            layouts: self.layouts,
            paragraphs: self.paragraphs,
            paints: self.paints,
            pages: self.pages,
            whole: self.whole,
            laid_width: self.laid_width,
            alignment: self.alignment,
            width,
            height: y,
            first_baseline,
            max_content_width,
            max_content_size: LogicalSize::new(max_content_width, max_content_height),
            min_content_size: LogicalSize::new(min_content_top[0].0, min_content_height),
            break_word: self.break_word,
            width_top,
            max_content_top,
            min_content_top,
            font_stack_version: self.font_stack_version,
            diagnostics,
            empty_line_height: self.empty_line_height,
        })
    }
}

pub(crate) struct TextBlock {
    text: smol_str::SmolStr,
    layouts: SmallVec<[Arc<ParagraphLayout>; 1]>,
    paragraphs: SmallVec<[Paragraph; 1]>,
    paints: SmallVec<[Option<ParagraphPaint>; 1]>,
    pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    whole: Option<WholePaint>,
    laid_width: LogicalPx,
    alignment: TextAlign,
    width: LogicalPx,
    height: LogicalPx,
    first_baseline: Option<LogicalPx>,
    max_content_width: LogicalPx,
    max_content_size: LogicalSize,
    min_content_size: LogicalSize,
    break_word: bool,
    width_top: [(LogicalPx, usize); 2],
    max_content_top: [(LogicalPx, usize); 2],
    min_content_top: [(LogicalPx, usize); 2],
    font_stack_version: u32,
    diagnostics: Vec<TextDiagnostic>,
    empty_line_height: LogicalPx,
}

pub(crate) struct TextBlockMeasure {
    inner: std::sync::Mutex<MeasureData>,
}

struct MeasureData {
    empty: bool,
    laid_width: LogicalPx,
    width: LogicalPx,
    height: LogicalPx,
    max_content_size: LogicalSize,
    min_content_size: LogicalSize,
    break_word: bool,
    empty_line_height: LogicalPx,
    layouts: Vec<Arc<ParagraphLayout>>,
}

impl TextBlockMeasure {
    pub(crate) fn from_block(block: &TextBlock) -> Arc<Self> {
        Arc::new(Self {
            inner: std::sync::Mutex::new(MeasureData {
                empty: block.text.is_empty(),
                laid_width: block.laid_width,
                width: block.width,
                height: block.height,
                max_content_size: block.max_content_size,
                min_content_size: block.min_content_size,
                break_word: block.break_word,
                empty_line_height: block.empty_line_height,
                layouts: block.layouts.iter().cloned().collect(),
            }),
        })
    }

    pub(crate) fn sync_full(&self, block: &TextBlock) {
        let mut data = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data.empty = block.text.is_empty();
        data.laid_width = block.laid_width;
        data.width = block.width;
        data.height = block.height;
        data.max_content_size = block.max_content_size;
        data.min_content_size = block.min_content_size;
        data.break_word = block.break_word;
        data.empty_line_height = block.empty_line_height;
        data.layouts.clear();
        data.layouts.extend(block.layouts.iter().cloned());
    }

    pub(crate) fn sync_edit(&self, block: &TextBlock, index: usize) {
        let mut data = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data.laid_width = block.laid_width;
        data.width = block.width;
        data.height = block.height;
        data.empty = block.text.is_empty();
        data.empty_line_height = block.empty_line_height;
        data.break_word = block.break_word;
        data.max_content_size = block.max_content_size;
        data.min_content_size = block.min_content_size;
        if let Some(slot) = data.layouts.get_mut(index) {
            *slot = Arc::clone(&block.layouts[index]);
        }
    }

    pub(crate) fn measure(
        &self,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<taffy::AvailableSpace>,
        editable: bool,
    ) -> LogicalSize {
        let data = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if data.empty {
            return if editable {
                LogicalSize::new(LogicalPx::ZERO, data.empty_line_height)
            } else {
                LogicalSize::ZERO
            };
        }
        if matches!(available.width, taffy::AvailableSpace::MaxContent) {
            return data.max_content_size;
        }
        if matches!(available.width, taffy::AvailableSpace::MinContent) {
            return data.min_content_size;
        }
        if let taffy::AvailableSpace::Definite(width) = available.width {
            let width = width.max(0.0);
            if width.to_bits() == data.laid_width.value().to_bits() {
                return LogicalSize::new(data.width, data.height);
            }
            if width >= data.max_content_size.width.value() {
                return data.max_content_size;
            }
            if !data.break_word && width <= data.min_content_size.width.value() {
                return data.min_content_size;
            }
        }
        let mut width = LogicalPx::ZERO;
        let mut height = LogicalPx::ZERO;
        for (index, layout) in data.layouts.iter().enumerate() {
            if layout.content_len() == 0 && layout.break_len() == 0 && layout.line_count() == 0 {
                height += paragraph_contribution_height(&data.layouts, index);
                continue;
            }
            let size = layout.shaped().measure(known, available);
            width = width.max(size.width);
            height += size.height - layout.trailing_line_height();
        }
        LogicalSize::new(width, height)
    }
}

impl TextBlock {
    #[must_use]
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub(crate) fn laid_width(&self) -> LogicalPx {
        self.laid_width
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn width(&self) -> LogicalPx {
        self.width
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn height(&self) -> LogicalPx {
        self.height
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn first_baseline(&self) -> Option<LogicalPx> {
        self.first_baseline
    }

    #[must_use]
    pub(crate) fn max_content_width(&self) -> LogicalPx {
        self.max_content_width
    }

    #[must_use]
    pub(crate) fn font_stack_version(&self) -> u32 {
        self.font_stack_version
    }

    #[must_use]
    pub(crate) fn diagnostics(&self) -> &[TextDiagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub(crate) fn paragraph_count(&self) -> usize {
        self.paragraphs.len()
    }

    #[must_use]
    pub(crate) fn line_count(&self) -> usize {
        (0..self.paragraphs.len())
            .map(|index| self.paragraph_line_count(index))
            .sum()
    }

    #[must_use]
    pub(crate) fn paragraph_content_range(&self, index: usize) -> Option<core::ops::Range<usize>> {
        let paragraph = self.paragraphs.get(index)?;
        let layout = self.layouts.get(index)?;
        Some(paragraph.text.start..paragraph.text.start + layout.content_len())
    }

    #[must_use]
    pub(crate) fn paragraph_line_count(&self, index: usize) -> usize {
        let Some(layout) = self.layouts.get(index) else {
            return 0;
        };
        if layout.line_count() == 0 {
            usize::from(!self.text.is_empty())
        } else {
            layout.line_count()
        }
    }

    #[must_use]
    pub(crate) fn paragraph_height(&self, index: usize) -> LogicalPx {
        if index >= self.layouts.len() {
            return LogicalPx::ZERO;
        }
        paragraph_contribution_height(&self.layouts, index)
    }

    #[must_use]
    pub(crate) fn diagnostics_are_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    #[must_use]
    pub(crate) fn paints_are_live(&self, generation: u32, color_generation: u32) -> bool {
        self.paints.iter().all(|paint| {
            paint
                .as_ref()
                .is_none_or(|paint| paint.live_in(generation, color_generation))
        })
    }

    pub(crate) fn set_paragraph_paint(&mut self, index: usize, paint: ParagraphPaint) {
        if let Some(slot) = self.paints.get_mut(index) {
            *slot = Some(paint);
        }
    }

    pub(crate) fn mark_paints_incomplete(&mut self) {
        for paint in self.paints.iter_mut().flatten() {
            paint.mark_incomplete();
        }
    }

    pub(crate) fn push_page(&mut self, page: crate::text::atlas::GlyphPageRef) {
        if !self.pages.contains(&page) {
            self.pages.push(page);
        }
    }

    pub(crate) fn clear_pages(&mut self) {
        self.pages.clear();
    }

    pub(crate) fn apply_single_paragraph_edit(
        &mut self,
        index: usize,
        layout: Arc<ParagraphLayout>,
        text: core::ops::Range<usize>,
        new_text: smol_str::SmolStr,
    ) -> bool {
        if index >= self.layouts.len() || self.whole.is_some() {
            return false;
        }
        let old_height = if self.text.is_empty() {
            LogicalPx::ZERO
        } else {
            self.paragraph_height(index)
        };
        let delta = text.len() as isize - self.paragraphs[index].text.len() as isize;
        let (old_max_content_height, old_min_height) = if self.text.is_empty() {
            (LogicalPx::ZERO, LogicalPx::ZERO)
        } else {
            (
                paragraph_max_height(&self.layouts, index),
                paragraph_min_height(&self.layouts, index),
            )
        };
        self.text = new_text;
        self.paragraphs[index].text = text;
        self.layouts[index] = layout;
        self.paints[index] = None;
        let new_height = if self.text.is_empty() {
            LogicalPx::ZERO
        } else {
            paragraph_contribution_height(&self.layouts, index)
        };
        let height_delta = new_height - old_height;
        for paragraph in self.paragraphs.iter_mut().skip(index + 1) {
            paragraph.text.start = (paragraph.text.start as isize + delta) as usize;
            paragraph.text.end = (paragraph.text.end as isize + delta) as usize;
            paragraph.top += height_delta;
        }
        self.height += height_delta;
        let new_width = self.layouts[index].width();
        update_top_two(&mut self.width_top, index, new_width);
        let new_max_content = self.layouts[index].max_content();
        update_top_two(&mut self.max_content_top, index, new_max_content.width);
        let new_max_height = if self.text.is_empty() {
            LogicalPx::ZERO
        } else {
            paragraph_max_height(&self.layouts, index)
        };
        let max_height = (self.max_content_size.height - old_max_content_height + new_max_height)
            .max(LogicalPx::ZERO);
        update_top_two(
            &mut self.min_content_top,
            index,
            self.layouts[index].min_content().width,
        );
        let new_min_height = if self.text.is_empty() {
            LogicalPx::ZERO
        } else {
            paragraph_min_height(&self.layouts, index)
        };
        let min_height =
            (self.min_content_size.height - old_min_height + new_min_height).max(LogicalPx::ZERO);
        self.width = self.width_top[0].0;
        self.max_content_width = self.max_content_top[0].0;
        self.max_content_size = LogicalSize::new(self.max_content_width, max_height);
        self.min_content_size = LogicalSize::new(self.min_content_top[0].0, min_height);
        if self.text.is_empty() {
            self.height = LogicalPx::ZERO;
            if let Some(metrics) = self
                .layouts
                .first()
                .and_then(|layout| layout.empty_metrics())
            {
                self.empty_line_height = metrics.line_height;
            }
        }
        if index == 0 {
            self.first_baseline = self.layouts[0].layout().first_baseline;
        }
        true
    }

    #[must_use]
    pub(crate) fn layouts(&self) -> &[Arc<ParagraphLayout>] {
        &self.layouts
    }

    #[must_use]
    pub(crate) fn paragraphs(&self) -> &[Paragraph] {
        &self.paragraphs
    }

    #[must_use]
    pub(crate) fn paint(&self, index: usize) -> Option<&ParagraphPaint> {
        self.paints.get(index).and_then(Option::as_ref)
    }

    #[must_use]
    pub(crate) fn whole_painted(&self) -> Option<(&Arc<GlyphLayout>, &[RunHeader])> {
        self.whole
            .as_ref()
            .and_then(|whole| whole.painted.as_ref())
            .map(|(layout, runs)| (layout, runs.as_slice()))
    }

    #[must_use]
    pub(crate) fn is_fallback_whole(&self) -> bool {
        self.whole.is_some()
    }

    #[must_use]
    pub(crate) fn paint_states(&self) -> &[Option<ParagraphPaint>] {
        &self.paints
    }

    #[must_use]
    pub(crate) fn pages(&self) -> &[crate::text::atlas::GlyphPageRef] {
        &self.pages
    }

    fn rebuild(
        self: &Arc<Self>,
        paints: SmallVec<[Option<ParagraphPaint>; 1]>,
        pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
        whole: Option<WholePaint>,
    ) -> Arc<Self> {
        Arc::new(Self {
            text: self.text.clone(),
            layouts: self.layouts.clone(),
            paragraphs: self.paragraphs.clone(),
            paints,
            pages,
            whole,
            laid_width: self.laid_width,
            alignment: self.alignment,
            width: self.width,
            height: self.height,
            first_baseline: self.first_baseline,
            max_content_width: self.max_content_width,
            max_content_size: self.max_content_size,
            min_content_size: self.min_content_size,
            break_word: self.break_word,
            width_top: self.width_top,
            max_content_top: self.max_content_top,
            min_content_top: self.min_content_top,
            font_stack_version: self.font_stack_version,
            diagnostics: self.diagnostics.clone(),
            empty_line_height: self.empty_line_height,
        })
    }

    #[must_use]
    pub(crate) fn recolor_runs(self: &Arc<Self>, style: &super::ResolvedTextStyle) -> Arc<Self> {
        let mut paints = self.paints.clone();
        for (index, paint) in paints.iter_mut().enumerate() {
            let Some(paint) = paint else {
                continue;
            };
            let paragraph = &self.paragraphs[index];
            let mut run_index = 0usize;
            for line in &self.layouts[index].layout().lines {
                for item in &line.items {
                    let LayoutItem::GlyphRun(run) = item else {
                        continue;
                    };
                    if let Some(header) = paint.runs.get_mut(run_index) {
                        header.color = style.explicit_run_color(
                            &(paragraph.text.start + run.text_range.start
                                ..paragraph.text.start + run.text_range.end),
                        );
                    }
                    run_index += 1;
                }
            }
        }
        let mut whole = self.whole.clone();
        if let Some(whole_paint) = whole.as_mut()
            && let Some((layout, runs)) = whole_paint.painted.as_mut()
        {
            let mut run_index = 0usize;
            for line in &layout.lines {
                for item in &line.items {
                    let LayoutItem::GlyphRun(run) = item else {
                        continue;
                    };
                    if let Some(header) = runs.get_mut(run_index) {
                        header.color = style.explicit_run_color(&run.text_range);
                    }
                    run_index += 1;
                }
            }
        }
        self.rebuild(paints, self.pages.clone(), whole)
    }

    pub(crate) fn with_paints(
        self: &Arc<Self>,
        paints: SmallVec<[Option<ParagraphPaint>; 1]>,
        pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    ) -> Arc<Self> {
        self.rebuild(paints, pages, self.whole.clone())
    }

    pub(crate) fn with_whole_paint(
        self: &Arc<Self>,
        layout: Arc<GlyphLayout>,
        runs: SmallVec<[RunHeader; 1]>,
    ) -> Arc<Self> {
        let whole = self.whole.as_ref().map(|whole| WholePaint {
            shaped: Arc::clone(&whole.shaped),
            painted: Some((layout, runs)),
        });
        self.rebuild(self.paints.clone(), self.pages.clone(), whole)
    }

    #[must_use]
    pub(crate) fn paragraph_at_byte(&self, byte: usize) -> Option<usize> {
        let byte = byte.min(self.text.len());
        let index = self
            .paragraphs
            .partition_point(|paragraph| paragraph.text.start <= byte);
        index.checked_sub(1)
    }

    #[must_use]
    pub(crate) fn paragraph_bytes(&self, index: usize) -> Option<core::ops::Range<usize>> {
        self.paragraphs
            .get(index)
            .map(|paragraph| paragraph.text.clone())
    }

    #[must_use]
    pub(crate) fn paragraph_for_edit(
        &self,
        range: core::ops::Range<usize>,
    ) -> core::ops::Range<usize> {
        let len = self.text.len();
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let first = self.paragraph_at_byte(start).unwrap_or(0);
        let last = if end > start {
            self.paragraph_at_byte(end - 1).unwrap_or(first)
        } else {
            first
        };
        first..last + 1
    }

    #[must_use]
    pub(crate) fn paragraph_global_byte(&self, index: usize, local: usize) -> Option<usize> {
        self.paragraphs.get(index)?.global_byte(local)
    }

    #[must_use]
    pub(crate) fn paragraph_local_byte(&self, index: usize, byte: usize) -> Option<usize> {
        self.paragraphs.get(index)?.local_byte(byte)
    }

    #[must_use]
    pub(crate) fn edit_affects_paragraphs(
        &self,
        range: core::ops::Range<usize>,
        inserted: &str,
    ) -> core::ops::Range<usize> {
        let len = self.text.len();
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let first = self.paragraph_at_byte(start).unwrap_or(0);
        let mut last = if end > start {
            self.paragraph_at_byte(end - 1).unwrap_or(first)
        } else {
            first
        };
        let removed = &self.text[start..end];
        if removed
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}'))
        {
            last = (last + 1).min(self.paragraph_count().saturating_sub(1));
        }
        if inserted
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}'))
            && last + 1 < self.paragraph_count()
        {
            last = (last + 1).min(self.paragraph_count().saturating_sub(1));
        }
        first..last + 1
    }

    fn locate(&self, byte: usize) -> (usize, usize) {
        let byte = byte.min(self.text.len());
        let index = self.paragraph_at_byte(byte).unwrap_or(0);
        let content = self.paragraph_content_range(index).unwrap_or_default();
        let local = byte.saturating_sub(content.start);
        let local = local.min(content.len());
        (index, local)
    }

    #[must_use]
    pub(crate) fn caret_rect(&self, byte: usize) -> LogicalRect {
        let (index, local) = self.locate(byte);
        let paragraph = &self.layouts[index];
        if paragraph.layout().lines.is_empty() {
            let x = match self.alignment {
                TextAlign::Start | TextAlign::Left | TextAlign::Justify => LogicalPx::ZERO,
                TextAlign::Center => self.laid_width * 0.5,
                TextAlign::End | TextAlign::Right => self.laid_width,
            };
            return LogicalRect::new(
                x,
                self.paragraphs[index].top,
                crate::math::px(1.0),
                self.paragraph_height(index),
            );
        }
        let rect = paragraph
            .shaped()
            .caret_rect(self.laid_width, self.alignment, local);
        rect.translate(LogicalPoint::new(
            LogicalPx::ZERO,
            self.paragraphs[index].top,
        ))
    }

    #[must_use]
    pub(crate) fn selection_rects(&self, anchor: usize, focus: usize) -> Vec<LogicalRect> {
        let start = anchor.min(focus).min(self.text.len());
        let end = anchor.max(focus).min(self.text.len());
        if start == end {
            return Vec::new();
        }
        let mut rects = Vec::new();
        let first = self.paragraph_at_byte(start).unwrap_or(0);
        for index in first..self.paragraphs.len() {
            let paragraph = &self.paragraphs[index];
            if index > first && paragraph.text.start >= end {
                break;
            }
            let local_start = start.saturating_sub(paragraph.text.start);
            let local_end = end.saturating_sub(paragraph.text.start);
            let local_start = local_start.min(paragraph.text.len());
            let local_end = local_end.min(paragraph.text.len());
            if local_end <= local_start {
                continue;
            }
            rects.extend(
                self.layouts[index]
                    .shaped()
                    .selection_rects(self.laid_width, self.alignment, local_start, local_end)
                    .into_iter()
                    .map(|rect| rect.translate(LogicalPoint::new(LogicalPx::ZERO, paragraph.top))),
            );
        }
        rects
    }

    #[must_use]
    pub(crate) fn byte_index_at(&self, point: LogicalPoint) -> usize {
        let mut index = self
            .paragraphs
            .iter()
            .enumerate()
            .take_while(|(index, paragraph)| {
                paragraph.top + self.paragraph_height(*index) <= point.y
            })
            .count();
        if index >= self.paragraphs.len() {
            index = self.paragraphs.len().saturating_sub(1);
        }
        let paragraph = &self.paragraphs[index];
        let local = LogicalPoint::new(point.x, point.y - paragraph.top);
        let local_byte = self.layouts[index]
            .shaped()
            .byte_index_at(self.laid_width, self.alignment, local)
            .min(paragraph.text.len());
        paragraph.text.start + local_byte
    }

    #[must_use]
    pub(crate) fn composition_underline_rects(
        &self,
        range: core::ops::Range<usize>,
        font_size: LogicalPx,
        thickness: LogicalPx,
    ) -> Vec<LogicalRect> {
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len());
        if start >= end {
            return Vec::new();
        }
        let mut rects = Vec::new();
        let first = self.paragraph_at_byte(start).unwrap_or(0);
        for index in first..self.paragraphs.len() {
            let paragraph = &self.paragraphs[index];
            if index > first && paragraph.text.start >= end {
                break;
            }
            let local_start = start.saturating_sub(paragraph.text.start);
            let local_end = end.saturating_sub(paragraph.text.start);
            let local_start = local_start.min(paragraph.text.len());
            let local_end = local_end.min(paragraph.text.len());
            if local_end <= local_start {
                continue;
            }
            rects.extend(
                self.layouts[index]
                    .shaped()
                    .composition_underline_rects(
                        self.laid_width,
                        self.alignment,
                        local_start..local_end,
                        font_size,
                        thickness,
                    )
                    .into_iter()
                    .map(|rect| rect.translate(LogicalPoint::new(LogicalPx::ZERO, paragraph.top))),
            );
        }
        rects
    }

    #[must_use]
    pub(crate) fn has_only_ltr_runs(&self) -> bool {
        self.layouts
            .iter()
            .all(|layout| layout.shaped().has_only_ltr_runs())
    }

    #[must_use]
    pub(crate) fn line_metrics(&self) -> TextLineMetrics {
        if self.text.is_empty()
            && let Some(metrics) = self
                .layouts
                .first()
                .and_then(|layout| layout.empty_metrics())
        {
            return metrics;
        }
        let line_height = self
            .layouts
            .first()
            .map_or(self.empty_line_height, |layout| {
                layout
                    .layout()
                    .lines
                    .first()
                    .map_or_else(|| layout.fallback_line_height(), |line| line.line_height)
            });
        TextLineMetrics {
            line_height,
            first_baseline: self.first_baseline,
            line_count: self.line_count(),
            content_height: self.height,
        }
    }

    #[must_use]
    pub(crate) fn converged_byte(&self, byte: usize) -> usize {
        let len = self.text.len();
        if byte >= len {
            return len;
        }
        if byte == 0 {
            return 0;
        }
        let (index, local) = self.locate(byte);
        let paragraph = &self.paragraphs[index];
        self.layouts[index]
            .with_broken_layout(self.laid_width, self.alignment, |layout| {
                Cluster::from_byte_index(layout, local).map(|cluster| cluster.text_range().start)
            })
            .flatten()
            .map_or(paragraph.text.start + local, |local| {
                paragraph.text.start + local
            })
    }

    #[must_use]
    pub(crate) fn upstream_cluster(
        &self,
        byte: usize,
        downstream: bool,
    ) -> Option<core::ops::Range<usize>> {
        let (index, local) = self.locate(byte);
        if local == 0 {
            let previous_index = index.checked_sub(1)?;
            let previous = self.paragraphs.get(previous_index)?;
            let content = self.paragraph_content_range(previous_index)?;
            if previous.text.end > content.end {
                return Some(content.end..previous.text.end);
            }
            return None;
        }
        let layout = &self.layouts[index];
        let affinity = if downstream {
            Affinity::Downstream
        } else {
            Affinity::Upstream
        };
        let range = layout
            .with_broken_layout(self.laid_width, self.alignment, |layout| {
                let cursor = Cursor::from_byte_index(layout, local, affinity);
                cursor
                    .upstream_cluster(layout)
                    .map(|cluster| cluster.text_range())
            })
            .flatten()?;
        let text_start = self.paragraphs[index].text.start;
        Some(text_start + range.start..text_start + range.end)
    }

    #[must_use]
    pub(crate) fn downstream_cluster(
        &self,
        byte: usize,
        downstream: bool,
    ) -> Option<core::ops::Range<usize>> {
        let (index, local) = self.locate(byte);
        let paragraph = &self.paragraphs[index];
        if local >= paragraph.text.len() {
            return None;
        }
        let layout = &self.layouts[index];
        let affinity = if downstream {
            Affinity::Downstream
        } else {
            Affinity::Upstream
        };
        let range = layout
            .with_broken_layout(self.laid_width, self.alignment, |layout| {
                let cursor = Cursor::from_byte_index(layout, local, affinity);
                cursor
                    .downstream_cluster(layout)
                    .map(|cluster| cluster.text_range())
            })
            .flatten()?;
        let text_start = self.paragraphs[index].text.start;
        Some(text_start + range.start..text_start + range.end)
    }

    #[must_use]
    pub(crate) fn measure(
        &self,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<taffy::AvailableSpace>,
    ) -> LogicalSize {
        if self.text.is_empty() {
            return LogicalSize::ZERO;
        }
        if let Some(whole) = &self.whole {
            return whole.shaped.measure(known, available);
        }
        self.measure_paragraphs(known, available)
    }

    #[must_use]
    pub(crate) fn measure_editable(
        &self,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<taffy::AvailableSpace>,
    ) -> LogicalSize {
        if self.text.is_empty() {
            return LogicalSize::new(LogicalPx::ZERO, self.empty_line_height);
        }
        if let Some(whole) = &self.whole {
            return whole.shaped.measure_editable(known, available);
        }
        self.measure_paragraphs(known, available)
    }

    fn measure_paragraphs(
        &self,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<taffy::AvailableSpace>,
    ) -> LogicalSize {
        if matches!(available.width, taffy::AvailableSpace::MaxContent) {
            return self.max_content_size;
        }
        if let taffy::AvailableSpace::Definite(width) = available.width
            && width.max(0.0).to_bits() == self.laid_width.value().to_bits()
        {
            return LogicalSize::new(self.width, self.height);
        }
        let mut width = LogicalPx::ZERO;
        let mut height = LogicalPx::ZERO;
        for (index, layout) in self.layouts.iter().enumerate() {
            if layout.content_len() == 0 && layout.break_len() == 0 && layout.line_count() == 0 {
                height += paragraph_contribution_height(&self.layouts, index);
                continue;
            }
            let size = layout.shaped().measure(known, available);
            width = width.max(size.width);
            height += size.height - layout.trailing_line_height();
        }
        LogicalSize::new(width, height)
    }

    #[must_use]
    pub(crate) fn approx_paragraph_bytes(&self) -> usize {
        self.layouts
            .iter()
            .map(|layout| {
                core::mem::size_of::<ParagraphLayout>()
                    + layout.line_count() * core::mem::size_of::<super::shape::LayoutLine>()
                    + layout.shaped().text().len()
            })
            .sum()
    }
}

fn trailing_blank_height(layouts: &[Arc<ParagraphLayout>], index: usize) -> Option<LogicalPx> {
    index
        .checked_sub(1)
        .and_then(|index| layouts.get(index))
        .filter(|previous| {
            previous.break_len() > 0 && previous.trailing_line_height() > LogicalPx::ZERO
        })
        .map(|previous| previous.trailing_line_height())
}

fn paragraph_contribution_height(layouts: &[Arc<ParagraphLayout>], index: usize) -> LogicalPx {
    let layout = &layouts[index];
    if layout.line_count() > 0 {
        return layout.height();
    }
    trailing_blank_height(layouts, index).unwrap_or_else(|| layout.fallback_line_height())
}

fn paragraph_max_height(layouts: &[Arc<ParagraphLayout>], index: usize) -> LogicalPx {
    let layout = &layouts[index];
    if layout.line_count() == 0 && layout.content_len() == 0 && layout.break_len() == 0 {
        return trailing_blank_height(layouts, index)
            .unwrap_or_else(|| layout.fallback_line_height());
    }
    let max_height = layout.max_content().height;
    if layout.break_len() > 0 {
        return (max_height - layout.trailing_line_height()).max(LogicalPx::ZERO);
    }
    max_height
}

fn paragraph_min_height(layouts: &[Arc<ParagraphLayout>], index: usize) -> LogicalPx {
    let layout = &layouts[index];
    if layout.line_count() == 0 {
        return trailing_blank_height(layouts, index)
            .unwrap_or_else(|| layout.fallback_line_height());
    }
    (layout.min_content().height - layout.trailing_line_height()).max(LogicalPx::ZERO)
}

fn push_top_two(top: &mut [(LogicalPx, usize); 2], index: usize, value: LogicalPx) {
    if top[0].1 == index {
        top[0].0 = value;
    } else if top[1].1 == index {
        top[1].0 = value;
    } else if value > top[0].0 {
        top[1] = top[0];
        top[0] = (value, index);
    } else if value > top[1].0 {
        top[1] = (value, index);
    }
    if top[0].0 < top[1].0 {
        top.swap(0, 1);
    }
}

fn update_top_two(top: &mut [(LogicalPx, usize); 2], index: usize, value: LogicalPx) {
    push_top_two(top, index, value);
}

#[cfg(test)]
pub(crate) fn test_single_line_layout(text: &str) -> Arc<GlyphLayout> {
    test_layout(
        text,
        &[core::ops::Range {
            start: 0,
            end: text.len(),
        }],
    )
}

#[cfg(test)]
pub(crate) fn test_block_with_blank_run(text: &str, width: LogicalPx) -> Arc<TextBlock> {
    let layout = test_single_line_layout(text);
    let shaped = Arc::clone(&layout.shaped);
    let paragraph = test_paragraph_layout_from_parts(layout, shaped, crate::math::px(20.0));
    let mut builder = BlockBuilder::new(
        smol_str::SmolStr::new(text),
        width,
        TextAlign::Left,
        1,
        crate::math::px(16.0),
    );
    let blank: Arc<[crate::paint::primitive::GlyphQuad]> =
        Arc::from(vec![crate::paint::primitive::GlyphQuad::BLANK].into_boxed_slice());
    builder.push(
        paragraph,
        0..text.len(),
        Some(ParagraphPaint::new(
            smallvec::smallvec![RunHeader::new(None, blank)],
            1,
            1,
        )),
    );
    builder.finish()
}

#[cfg(test)]
pub(crate) fn test_paragraph_layout(
    key: ParagraphContentKey,
    text: &str,
    lines: &[core::ops::Range<usize>],
) -> Arc<ParagraphLayout> {
    let layout = test_layout(text, lines);
    let shaped = Arc::clone(&layout.shaped);
    Arc::new(ParagraphLayout {
        key,
        layout,
        shaped,
        fallback_line_height: crate::math::px(20.0),
        empty_metrics: None,
        content_len: text.len(),
        break_len: 0,
        trailing_line_height: crate::math::px(20.0),
        max_content: LogicalSize::new(crate::math::px(10.0), crate::math::px(20.0)),
        min_content: LogicalSize::new(crate::math::px(10.0), crate::math::px(20.0)),
    })
}

#[cfg(test)]
pub(crate) fn test_paragraph_layout_from_parts(
    layout: Arc<GlyphLayout>,
    shaped: Arc<ShapedText>,
    fallback_line_height: LogicalPx,
) -> Arc<ParagraphLayout> {
    let key = ParagraphContentKey::new(
        &TextContent::new(
            smol_str::SmolStr::new(layout.text.as_str()),
            super::TextStylePatch::new(crate::math::px(16.0)),
        ),
        1,
        crate::math::px(100.0),
        &super::ResolvedTextStyle::resolve(&super::TextStylePatch::new(crate::math::px(16.0))),
        crate::math::DevicePixelRatio::ONE,
    );
    let content_len = layout.text.len();
    let max_content = LogicalSize::new(layout.width, layout.height);
    Arc::new(ParagraphLayout {
        key,
        layout,
        shaped,
        fallback_line_height,
        empty_metrics: None,
        content_len,
        break_len: 0,
        trailing_line_height: crate::math::LogicalPx::ZERO,
        max_content,
        min_content: LogicalSize::new(crate::math::px(10.0), fallback_line_height),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{LayoutItem, layout_paragraph, paragraph_contents, split_paragraph_ranges};
    use crate::{
        math::{DevicePixelRatio, px},
        text::{
            ResolvedTextStyle, TextAlign, TextContent, TextStylePatch, context::TextContext,
            shape::LayoutLine,
        },
    };

    fn block_from_content(
        context: &mut TextContext,
        content: &TextContent,
        width: f32,
        align: TextAlign,
    ) -> Arc<super::TextBlock> {
        let style = ResolvedTextStyle::new(&content.style, content.runs());
        let mut builder = super::BlockBuilder::new(
            content.text.clone(),
            px(width),
            align,
            1,
            style.size * style.line_height.unwrap_or(1.0),
        );
        for (paragraph, range) in paragraph_contents(content) {
            let (layout, _hit) = layout_paragraph(
                context,
                &paragraph,
                px(width),
                &style,
                DevicePixelRatio::ONE,
            );
            builder.push(Arc::new(layout), range, None);
        }
        builder.finish()
    }

    fn block_for(
        context: &mut TextContext,
        text: &str,
        width: f32,
        align: TextAlign,
    ) -> Arc<super::TextBlock> {
        let content = TextContent::new(text, TextStylePatch::new(px(16.0)).with_alignment(align));
        block_from_content(context, &content, width, align)
    }

    #[test]
    fn paragraphs_split_hard_breaks_and_empty_paragraphs() {
        let block = block_for(&mut TextContext::new(), "a\nb\n\nc", 100.0, TextAlign::Left);
        assert_eq!(block.paragraph_count(), 4);
        assert_eq!(block.paragraph_bytes(0), Some(0..2));
        assert_eq!(block.paragraph_bytes(1), Some(2..4));
        assert_eq!(block.paragraph_bytes(2), Some(4..5));
        assert_eq!(block.paragraph_bytes(3), Some(5..6));
        assert_eq!(block.paragraph_at_byte(0), Some(0));
        assert_eq!(block.paragraph_at_byte(2), Some(1));
        assert_eq!(block.paragraph_at_byte(5), Some(3));
        assert_eq!(block.paragraph_at_byte(6), Some(3), "末尾字节钳到最后一段");
    }

    #[test]
    fn soft_wrapped_lines_stay_in_one_paragraph() {
        let block = block_for(
            &mut TextContext::new(),
            "one two three four five",
            40.0,
            TextAlign::Left,
        );
        assert_eq!(block.paragraph_count(), 1);
        assert!(block.line_count() > 1);
        let paragraph = &block.paragraphs()[0];
        assert_eq!(paragraph.local_byte(4), Some(4));
        assert_eq!(paragraph.global_byte(4), Some(4));
    }

    #[test]
    fn empty_text_has_one_empty_paragraph() {
        let block = block_for(&mut TextContext::new(), "", 100.0, TextAlign::Left);
        assert_eq!(block.paragraph_count(), 1);
        assert_eq!(block.line_count(), 0);
        assert_eq!(block.paragraph_at_byte(0), Some(0));
        let metrics = block.line_metrics();
        assert_eq!(metrics.line_count, 1, "空文本度量恒为一行 strut");
        assert!(metrics.first_baseline.is_some());
        assert_eq!(
            block.measure_editable(
                taffy::Size {
                    width: None,
                    height: None,
                },
                taffy::Size {
                    width: taffy::AvailableSpace::MaxContent,
                    height: taffy::AvailableSpace::MaxContent,
                },
            ),
            crate::math::LogicalSize::new(crate::math::LogicalPx::ZERO, metrics.line_height),
        );
    }

    #[test]
    fn trailing_blank_paragraph_owns_the_final_blank_line() {
        let block = block_for(&mut TextContext::new(), "a\n", 100.0, TextAlign::Left);
        assert_eq!(block.paragraph_count(), 2);
        assert_eq!(block.paragraph_line_count(1), 1);
        assert_eq!(block.line_count(), 2);
    }

    #[test]
    fn paragraph_split_handles_newline_semantics() {
        for (text, expected) in [
            ("", vec![core::ops::Range { start: 0, end: 0 }]),
            ("a", vec![core::ops::Range { start: 0, end: 1 }]),
            ("a\nb", vec![0..2, 2..3]),
            ("a\n", vec![0..2, 2..2]),
            ("a\r\nb", vec![0..3, 3..4]),
            ("a\rb", vec![0..2, 2..3]),
            ("a\u{2028}b", vec![0..4, 4..5]),
            ("a\n\nb", vec![0..2, 2..3, 3..4]),
        ] {
            assert_eq!(
                split_paragraph_ranges(text).into_vec(),
                expected,
                "{text:?}"
            );
        }
    }

    #[test]
    fn edit_range_maps_to_affected_paragraphs() {
        let block = block_for(
            &mut TextContext::new(),
            "aa\nbb\n\ncc",
            100.0,
            TextAlign::Left,
        );
        assert_eq!(block.paragraph_for_edit(0..1), 0..1);
        assert_eq!(block.paragraph_for_edit(2..4), 0..2);
        assert_eq!(block.paragraph_for_edit(3..4), 1..2);
        assert_eq!(block.paragraph_for_edit(6..8), 2..4);
        assert_eq!(block.paragraph_for_edit(2..2), 0..1);
        assert_eq!(block.paragraph_for_edit(9..9), 3..4);
        assert_eq!(block.paragraph_for_edit(0..9), 0..4);
    }

    #[test]
    fn merge_aware_edit_range_includes_merged_paragraph() {
        let block = block_for(&mut TextContext::new(), "aa\nbb", 100.0, TextAlign::Left);
        assert_eq!(block.paragraph_count(), 2);
        assert_eq!(
            block.edit_affects_paragraphs(2..3, ""),
            0..2,
            "删除段终止换行必须把后段并入受影响范围"
        );
        assert_eq!(
            block.edit_affects_paragraphs(2..2, "\n"),
            0..2,
            "插入换行拆分段同样影响后一段"
        );
        assert_eq!(
            block.edit_affects_paragraphs(1..1, "x"),
            0..1,
            "纯段内插入只影响当前段"
        );
        assert_eq!(
            block.edit_affects_paragraphs(2..4, ""),
            0..2,
            "删除换行及后段首字节合并两段"
        );
        assert_eq!(
            block.edit_affects_paragraphs(0..5, ""),
            0..2,
            "全选只覆盖现有段"
        );
    }

    fn glyphs(line: &LayoutLine) -> Vec<(u32, f32, f32)> {
        line.items
            .iter()
            .flat_map(|item| match item {
                LayoutItem::GlyphRun(run) => run
                    .glyphs
                    .iter()
                    .map(|glyph| (glyph.id, glyph.x.value(), glyph.y.value()))
                    .collect(),
                LayoutItem::InlineBox(_) => Vec::new(),
            })
            .collect()
    }

    fn local_glyphs(line: &LayoutLine, top: crate::math::LogicalPx) -> Vec<(u32, f32, f32)> {
        line.items
            .iter()
            .flat_map(|item| match item {
                LayoutItem::GlyphRun(run) => run
                    .glyphs
                    .iter()
                    .map(|glyph| (glyph.id, glyph.x.value(), glyph.y.value() + top.value()))
                    .collect(),
                LayoutItem::InlineBox(_) => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn independent_paragraph_layout_matches_whole_block_layout() {
        let mut context = TextContext::new();
        for (text, width, align) in [
            ("one two three four five", 80.0, TextAlign::Left),
            ("one two three four five six", 70.0, TextAlign::Left),
            ("one two\nthree four five", 90.0, TextAlign::Center),
        ] {
            let content =
                TextContent::new(text, TextStylePatch::new(px(16.0)).with_alignment(align));
            let style = ResolvedTextStyle::new(&content.style, content.runs());
            let (whole, _hit) = context.shape_cached(&content);
            let whole_layout = whole.layout(px(width), align);
            let mut builder = super::BlockBuilder::new(
                content.text.clone(),
                px(width),
                align,
                1,
                style.size * style.line_height.unwrap_or(1.0),
            );
            for (paragraph, range) in paragraph_contents(&content) {
                let (layout, _hit) = layout_paragraph(
                    &mut context,
                    &paragraph,
                    px(width),
                    &style,
                    DevicePixelRatio::ONE,
                );
                builder.push(Arc::new(layout), range, None);
            }
            let block = builder.finish();
            assert_eq!(
                block.line_count(),
                whole_layout.lines.len(),
                "{text:?} 行数"
            );
            assert!(
                (block.width() - whole_layout.width).abs() < px(0.01),
                "{text:?} 宽度：{} vs {}",
                block.width(),
                whole_layout.width
            );
            assert!(
                (block.height() - whole_layout.height).abs() < px(0.01),
                "{text:?} 高度"
            );
            assert_eq!(
                block.first_baseline(),
                whole_layout.first_baseline,
                "{text:?} 首基线"
            );
            let mut line_index = 0usize;
            for (index, paragraph) in block.paragraphs().iter().enumerate() {
                let local = block.layouts()[index].layout();
                assert_eq!(
                    local.lines.len(),
                    block.paragraph_line_count(index),
                    "段落视图行数"
                );
                for (offset, line) in local.lines.iter().enumerate() {
                    let expected = &whole_layout.lines[line_index];
                    assert_eq!(
                        line.text_range.start + paragraph.text.start,
                        expected.text_range.start
                    );
                    assert!((line.line_top + paragraph.top - expected.line_top).abs() < px(0.01));
                    assert!((line.baseline + paragraph.top - expected.baseline).abs() < px(0.01));
                    assert_eq!(
                        local_glyphs(line, paragraph.top),
                        glyphs(expected),
                        "{text:?} 行 {line_index} 字形"
                    );
                    let _ = offset;
                    line_index += 1;
                }
            }
        }
    }

    #[test]
    fn independent_paragraph_layout_matches_whole_empty_and_trailing_paragraphs() {
        let mut context = TextContext::new();
        for (text, width) in [
            ("", 100.0),
            ("a\n", 100.0),
            ("a\n\nb", 80.0),
            ("\n\n", 60.0),
        ] {
            let content = TextContent::new(text, TextStylePatch::new(px(16.0)));
            let style = ResolvedTextStyle::new(&content.style, content.runs());
            let (whole, _hit) = context.shape_cached(&content);
            let whole_layout = whole.layout(px(width), TextAlign::Left);
            let block = block_for(&mut context, text, width, TextAlign::Left);
            assert_eq!(
                block.line_count(),
                whole_layout.lines.len(),
                "{text:?} 行数"
            );
            assert!(
                (block.height() - whole_layout.height).abs() < px(0.01),
                "{text:?} 高度：{} vs {}",
                block.height(),
                whole_layout.height
            );
            assert!(
                (block.width() - whole_layout.width).abs() < px(0.01),
                "{text:?} 宽度：{} vs {}",
                block.width(),
                whole_layout.width
            );
            let mut line_index = 0usize;
            for (index, paragraph) in block.paragraphs().iter().enumerate() {
                let local = block.layouts()[index].layout();
                for line in &local.lines {
                    let expected = &whole_layout.lines[line_index];
                    assert_eq!(
                        line.text_range.start + paragraph.text.start,
                        expected.text_range.start
                    );
                    assert!((line.line_top + paragraph.top - expected.line_top).abs() < px(0.01));
                    assert!((line.baseline + paragraph.top - expected.baseline).abs() < px(0.01));
                    line_index += 1;
                }
            }
            let _ = style;
        }
    }

    #[test]
    fn paragraph_content_keys_are_independent_of_the_whole_block() {
        let context = TextContext::new();
        let content = TextContent::new(
            "hello paragraph",
            TextStylePatch::new(px(16.0)).with_alignment(TextAlign::Center),
        );
        let style = ResolvedTextStyle::new(&content.style, content.runs());
        let base = super::ParagraphContentKey::new(
            &content,
            context.font_stack_version(),
            px(120.0),
            &style,
            DevicePixelRatio::ONE,
        );
        assert_eq!(
            base,
            super::ParagraphContentKey::new(
                &content,
                context.font_stack_version(),
                px(120.0),
                &style,
                DevicePixelRatio::ONE,
            ),
            "同段落内容/宽度/对齐/字体栈/DPR 必须同一键"
        );
        let other_text = TextContent::new(
            "hello other",
            TextStylePatch::new(px(16.0)).with_alignment(TextAlign::Center),
        );
        assert_ne!(
            base,
            super::ParagraphContentKey::new(
                &other_text,
                context.font_stack_version(),
                px(120.0),
                &ResolvedTextStyle::new(&other_text.style, other_text.runs()),
                DevicePixelRatio::ONE,
            ),
            "段落文本必须进键"
        );
        assert_ne!(
            base,
            super::ParagraphContentKey::new(
                &content,
                context.font_stack_version(),
                px(121.0),
                &style,
                DevicePixelRatio::ONE,
            ),
            "宽度必须进键"
        );
        let left = ResolvedTextStyle::new(
            &TextStylePatch::new(px(16.0)).with_alignment(TextAlign::Left),
            &[],
        );
        assert_ne!(
            base,
            super::ParagraphContentKey::new(
                &content,
                context.font_stack_version(),
                px(120.0),
                &left,
                DevicePixelRatio::ONE,
            ),
            "对齐必须进键"
        );
        assert_ne!(
            base,
            super::ParagraphContentKey::new(
                &content,
                context.font_stack_version().wrapping_add(1),
                px(120.0),
                &style,
                DevicePixelRatio::ONE,
            ),
            "字体栈版本必须进键"
        );
        let dpr = DevicePixelRatio::new(2.0).expect("2x");
        assert_ne!(
            base,
            super::ParagraphContentKey::new(
                &content,
                context.font_stack_version(),
                px(120.0),
                &style,
                dpr,
            ),
            "DPR/ppem 必须进键"
        );
    }

    #[test]
    fn paragraph_geometry_matches_whole_block_geometry() {
        use parley::{Affinity, Cluster, Cursor};
        let mut context = TextContext::new();
        for (text, width, align) in [
            ("aa\nbb", 100.0, TextAlign::Left),
            ("one two three\nfour five\nsix", 60.0, TextAlign::Left),
            ("aa\n\nbb", 100.0, TextAlign::Center),
            ("aa\n", 100.0, TextAlign::Center),
            ("aa\n\n", 100.0, TextAlign::Right),
        ] {
            let content =
                TextContent::new(text, TextStylePatch::new(px(16.0)).with_alignment(align));
            let style = ResolvedTextStyle::new(&content.style, content.runs());
            let (whole, _hit) = context.shape_cached(&content);
            let whole_layout = whole.layout(px(width), align);
            let block = block_for(&mut context, text, width, align);
            for byte in 0..=text.len() {
                if !text.is_char_boundary(byte) {
                    continue;
                }
                let expected = whole.caret_rect(px(width), align, byte);
                let actual = block.caret_rect(byte);
                assert!(
                    (actual.origin.x - expected.origin.x).abs() < px(0.01)
                        && (actual.origin.y - expected.origin.y).abs() < px(0.01),
                    "{text:?} byte {byte} caret：{actual:?} vs {expected:?}"
                );
            }
            let mut samples = Vec::new();
            for byte in 0..=text.len() {
                if text.is_char_boundary(byte) {
                    samples.push(byte);
                }
            }
            for &anchor in &samples {
                for &focus in &samples {
                    let expected = whole.selection_rects(px(width), align, anchor, focus);
                    let actual = block.selection_rects(anchor, focus);
                    assert_eq!(
                        actual.len(),
                        expected.len(),
                        "{text:?} 选区 {anchor}..{focus}：{actual:?} vs {expected:?}"
                    );
                    for (left, right) in actual.iter().zip(expected.iter()) {
                        assert!(
                            (left.origin.x - right.origin.x).abs() < px(0.01)
                                && (left.origin.y - right.origin.y).abs() < px(0.01)
                                && (left.size.width - right.size.width).abs() < px(0.01)
                                && (left.size.height - right.size.height).abs() < px(0.01),
                            "{text:?} 选区 {anchor}..{focus}：{actual:?} vs {expected:?}"
                        );
                    }
                }
            }
            let height = whole_layout.height.value();
            let mut y = -4.0f32;
            while y <= height + 4.0 {
                let mut x = -4.0f32;
                while x <= width + 4.0 {
                    let point = crate::math::LogicalPoint::new(px(x), px(y));
                    let expected = whole.byte_index_at(px(width), align, point);
                    let actual = block.byte_index_at(point);
                    assert_eq!(
                        actual, expected,
                        "{text:?} point ({x},{y}) hit：{actual} vs {expected}"
                    );
                    x += 13.0;
                }
                y += 7.0;
            }
            for byte in 0..=text.len() {
                if !text.is_char_boundary(byte) {
                    continue;
                }
                let expected = whole
                    .with_broken_layout(px(width), align, |layout| {
                        Cluster::from_byte_index(layout, byte)
                            .map(|cluster| cluster.text_range().start)
                    })
                    .flatten()
                    .unwrap_or(byte);
                assert_eq!(
                    block.converged_byte(byte),
                    expected,
                    "{text:?} byte {byte} converged"
                );
            }
            for &byte in &samples {
                for downstream in [true, false] {
                    let expected = whole
                        .with_broken_layout(px(width), align, |layout| {
                            let affinity = if downstream {
                                Affinity::Downstream
                            } else {
                                Affinity::Upstream
                            };
                            let cursor = Cursor::from_byte_index(layout, byte, affinity);
                            cursor
                                .upstream_cluster(layout)
                                .map(|cluster| cluster.text_range())
                        })
                        .flatten();
                    let actual = block.upstream_cluster(byte, downstream);
                    assert_eq!(
                        actual, expected,
                        "{text:?} byte {byte} upstream affinity={downstream}"
                    );
                    let expected = whole
                        .with_broken_layout(px(width), align, |layout| {
                            let affinity = if downstream {
                                Affinity::Downstream
                            } else {
                                Affinity::Upstream
                            };
                            let cursor = Cursor::from_byte_index(layout, byte, affinity);
                            cursor
                                .downstream_cluster(layout)
                                .map(|cluster| cluster.text_range())
                        })
                        .flatten();
                    let actual = block.downstream_cluster(byte, downstream);
                    assert_eq!(
                        actual, expected,
                        "{text:?} byte {byte} downstream affinity={downstream}"
                    );
                }
            }
            let _ = style;
        }
    }

    #[test]
    fn block_measure_matches_whole_for_runs_and_boxes_across_breaks() {
        let mut context = TextContext::new();
        let base = TextStylePatch::new(px(16.0));
        let cases = [
            (
                "a\nb",
                120.0,
                vec![crate::text::TextRun::new(
                    1..2,
                    base.clone().with_line_height(2.0),
                )],
                Vec::new(),
            ),
            (
                "a\nb\n\nc",
                120.0,
                vec![crate::text::TextRun::new(
                    3..4,
                    base.clone().with_line_height(1.75),
                )],
                vec![crate::text::InlineBoxSpec {
                    id: 1,
                    index: 3,
                    size: crate::math::LogicalSize::new(px(30.0), px(40.0)),
                    baseline: None,
                    align: crate::text::InlineAlign::Middle,
                    paint: None,
                }],
            ),
            (
                "a\n",
                120.0,
                vec![crate::text::TextRun::new(
                    1..2,
                    base.clone().with_line_height(2.0),
                )],
                Vec::new(),
            ),
            ("one two three four five six", 60.0, Vec::new(), Vec::new()),
        ];
        let known = taffy::Size {
            width: None,
            height: None,
        };
        let max = taffy::Size {
            width: taffy::AvailableSpace::MaxContent,
            height: taffy::AvailableSpace::MaxContent,
        };
        let min = taffy::Size {
            width: taffy::AvailableSpace::MinContent,
            height: taffy::AvailableSpace::MaxContent,
        };
        for (text, width, runs, boxes) in cases {
            let content = TextContent::new(text, base.clone())
                .with_runs(runs)
                .with_inline_boxes(boxes);
            let block = block_from_content(&mut context, &content, width, TextAlign::Left);
            let (whole, _hit) = context.shape_cached(&content);
            let whole_layout = whole.layout(px(width), TextAlign::Left);
            let whole_max = whole.measure(known, max);
            let whole_min = whole.measure(known, min);
            assert_eq!(
                block.line_count(),
                whole_layout.lines.len(),
                "{text:?} 行数"
            );
            assert!(
                (block.height() - whole_layout.height).abs() < px(0.01),
                "{text:?} 高度：{} vs {}",
                block.height(),
                whole_layout.height
            );
            assert!(
                (block.max_content_size.height - whole_max.height).abs() < px(0.01),
                "{text:?} width {width} max 高度：{} vs {}",
                block.max_content_size.height,
                whole_max.height
            );
            assert!(
                (block.min_content_size.height - whole_min.height).abs() < px(0.01),
                "{text:?} width {width} min 高度：{} vs {}",
                block.min_content_size.height,
                whole_min.height
            );
        }
    }
}
