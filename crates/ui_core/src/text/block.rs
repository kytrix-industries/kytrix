use std::sync::Arc;

use smallvec::SmallVec;

use super::shape::{GlyphLayout, LayoutLine};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Paragraph {
    pub text: core::ops::Range<usize>,
    pub lines: core::ops::Range<usize>,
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

pub(crate) struct TextBlock {
    layout: Arc<GlyphLayout>,
    paragraphs: SmallVec<[Paragraph; 1]>,
}

impl TextBlock {
    pub(crate) fn new(layout: Arc<GlyphLayout>) -> Arc<Self> {
        let text = layout.text.as_str();
        let mut starts: SmallVec<[usize; 4]> = SmallVec::new();
        starts.push(0);
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(index + 1);
            }
        }
        let mut paragraphs: SmallVec<[Paragraph; 1]> = SmallVec::with_capacity(starts.len());
        let mut line_cursor = 0usize;
        for (paragraph_index, &start) in starts.iter().enumerate() {
            let end = starts
                .get(paragraph_index + 1)
                .copied()
                .unwrap_or(text.len());
            let line_start = line_cursor;
            while line_cursor < layout.lines.len() {
                let line_start_byte = layout.lines[line_cursor].text_range.start;
                let last = paragraph_index + 1 == starts.len();
                if line_start_byte < end || (last && line_start_byte <= end) {
                    line_cursor += 1;
                } else {
                    break;
                }
            }
            paragraphs.push(Paragraph {
                text: start..end,
                lines: line_start..line_cursor,
            });
        }
        if let Some(last) = paragraphs.last_mut() {
            last.lines.end = layout.lines.len();
        }
        Arc::new(Self { layout, paragraphs })
    }

    #[must_use]
    pub(crate) fn paragraphs(&self) -> &[Paragraph] {
        &self.paragraphs
    }

    #[must_use]
    pub(crate) fn paragraph_count(&self) -> usize {
        self.paragraphs.len()
    }

    #[must_use]
    pub(crate) fn line_count(&self) -> usize {
        self.layout.lines.len()
    }

    #[must_use]
    pub(crate) fn paragraph_at_byte(&self, byte: usize) -> Option<usize> {
        let byte = byte.min(self.layout.text.len());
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
        let len = self.layout.text.len();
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
    pub(crate) fn paragraph_layout(&self, index: usize) -> Option<ParagraphLayout> {
        let paragraph = self.paragraphs.get(index)?.clone();
        Some(ParagraphLayout {
            block: Arc::clone(&self.layout),
            paragraph,
        })
    }
}

pub(crate) struct ParagraphLayout {
    block: Arc<GlyphLayout>,
    paragraph: Paragraph,
}

impl ParagraphLayout {
    #[must_use]
    pub(crate) fn paragraph(&self) -> &Paragraph {
        &self.paragraph
    }

    pub(crate) fn lines(&self) -> impl Iterator<Item = &LayoutLine> {
        self.block
            .lines
            .iter()
            .skip(self.paragraph.lines.start)
            .take(self.paragraph.lines.len())
    }
}

#[cfg(test)]
pub(crate) fn test_layout(text: &str, lines: &[core::ops::Range<usize>]) -> Arc<GlyphLayout> {
    use crate::{
        math::px,
        text::{ResolvedTextStyle, TextStylePatch, shape::ShapedText},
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
mod tests {
    use super::{TextBlock, test_layout};

    #[test]
    fn paragraphs_split_hard_breaks_and_empty_paragraphs() {
        let layout = test_layout("a\nb\n\nc", &[0..2, 2..4, 4..5, 5..6]);
        let block = TextBlock::new(std::sync::Arc::clone(&layout));
        assert_eq!(block.paragraph_count(), 4);
        assert_eq!(block.paragraph_bytes(0), Some(0..2));
        assert_eq!(block.paragraph_bytes(1), Some(2..4));
        assert_eq!(block.paragraph_bytes(2), Some(4..5));
        assert_eq!(block.paragraph_bytes(3), Some(5..6));
        assert_eq!(block.paragraph_at_byte(0), Some(0), "首字节属于第一段");
        assert_eq!(block.paragraph_at_byte(2), Some(1));
        assert_eq!(block.paragraph_at_byte(5), Some(3));
        assert_eq!(block.paragraph_at_byte(6), Some(3), "末尾字节钳到最后一段");
    }

    #[test]
    fn soft_wrapped_lines_stay_in_one_paragraph() {
        let layout = test_layout("abcdef", &[0..2, 2..4, 4..6]);
        let block = TextBlock::new(std::sync::Arc::clone(&layout));
        assert_eq!(block.paragraph_count(), 1);
        assert_eq!(block.paragraph_layout(0).expect("段").lines().count(), 3);
        let paragraph = block.paragraph_layout(0).expect("段").paragraph().clone();
        assert_eq!(paragraph.local_byte(4), Some(4));
        assert_eq!(paragraph.global_byte(4), Some(4));
    }

    #[test]
    fn empty_text_has_one_empty_paragraph() {
        let layout = test_layout("", &[]);
        let block = TextBlock::new(std::sync::Arc::clone(&layout));
        assert_eq!(block.paragraph_count(), 1);
        assert_eq!(block.paragraph_layout(0).expect("段").lines().count(), 0);
        assert_eq!(block.paragraph_at_byte(0), Some(0));
    }

    #[test]
    fn trailing_blank_paragraph_owns_the_final_blank_line() {
        let layout = test_layout("a\n", &[0..2, 2..2]);
        let block = TextBlock::new(std::sync::Arc::clone(&layout));
        assert_eq!(block.paragraph_count(), 2);
        let trailing = block.paragraph_layout(1).expect("尾段");
        assert_eq!(trailing.lines().count(), 1, "尾随空段必须表达空行");
        assert_eq!(block.line_count(), 2);
    }

    #[test]
    fn paragraph_lines_partition_the_block_layout() {
        for (text, lines) in [
            ("a\nb\n\nc", vec![0..2, 2..4, 4..5, 5..6]),
            ("abcdef", vec![0..3, 3..6]),
            ("", vec![]),
            ("a\n", vec![0..2, 2..2]),
        ] {
            let layout = test_layout(text, &lines);
            let block = TextBlock::new(std::sync::Arc::clone(&layout));
            let mut next = 0usize;
            for paragraph in block.paragraphs() {
                assert_eq!(paragraph.lines.start, next, "{text:?} 段落行区间必须连续");
                next = paragraph.lines.end;
            }
            assert_eq!(next, layout.lines.len(), "{text:?} 段落必须覆盖全部行");
        }
    }

    #[test]
    fn edit_range_maps_to_affected_paragraphs() {
        let layout = test_layout("aa\nbb\n\ncc", &[0..3, 3..6, 6..7, 7..9]);
        let block = TextBlock::new(std::sync::Arc::clone(&layout));
        assert_eq!(block.paragraph_for_edit(0..1), 0..1);
        assert_eq!(block.paragraph_for_edit(2..4), 0..2, "跨过 hard break 结尾");
        assert_eq!(block.paragraph_for_edit(3..4), 1..2);
        assert_eq!(block.paragraph_for_edit(6..8), 2..4);
        assert_eq!(block.paragraph_for_edit(2..2), 0..1, "边界插入归属当前段");
        assert_eq!(block.paragraph_for_edit(9..9), 3..4, "末尾插入归属最后一段");
        assert_eq!(block.paragraph_for_edit(0..9), 0..4);
    }
}
