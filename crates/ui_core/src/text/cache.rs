use std::{hash::Hash, mem::size_of};

use smallvec::SmallVec;

pub(crate) use crate::text::keys::ShapeKey;
use crate::text::{
    block::{ParagraphLayout, TextBlock},
    keys::TextLayoutKey,
    shape::{GlyphLayout, LayoutItem, ShapedText},
};

const SHAPE_CACHE_BUDGET: usize = 8 * 1024 * 1024;

const NIL: u32 = u32::MAX;

struct Node<K, V> {
    key: K,
    value: Option<V>,
    bytes: usize,
    prev: u32,
    next: u32,
}

pub(crate) struct LruCache<K, V> {
    entries: ahash::HashMap<K, u32>,
    nodes: Vec<Option<Node<K, V>>>,
    free: Vec<u32>,
    head: u32,
    tail: u32,
    bytes: usize,
    budget: usize,
    #[cfg(test)]
    steps: u64,
}

impl<K: Hash + Eq + Clone, V> LruCache<K, V> {
    fn new(budget: usize) -> Self {
        Self {
            entries: ahash::HashMap::default(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: NIL,
            tail: NIL,
            bytes: 0,
            budget,
            #[cfg(test)]
            steps: 0,
        }
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        let index = *self.entries.get(key)?;
        self.detach(index);
        self.attach_front(index);
        self.nodes[index as usize]
            .as_ref()
            .and_then(|node| node.value.as_ref())
    }

    pub(crate) fn insert(&mut self, key: K, value: V, bytes: usize) {
        if let Some(index) = self.entries.get(&key).copied() {
            self.detach(index);
            let old = {
                let node = self.node_mut(index);
                let old = node.bytes;
                node.bytes = bytes;
                node.value = Some(value);
                old
            };
            self.bytes = self.bytes.saturating_sub(old).saturating_add(bytes);
            self.attach_front(index);
        } else {
            let index = self.allocate(key, value, bytes);
            self.attach_front(index);
            self.bytes = self.bytes.saturating_add(bytes);
        }
        self.trim();
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = NIL;
        self.tail = NIL;
        self.bytes = 0;
    }

    fn allocate(&mut self, key: K, value: V, bytes: usize) -> u32 {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                let index = u32::try_from(self.nodes.len()).expect("cache node index fits u32");
                self.nodes.push(None);
                index
            }
        };
        self.nodes[index as usize] = Some(Node {
            key: key.clone(),
            value: Some(value),
            bytes,
            prev: NIL,
            next: NIL,
        });
        self.entries.insert(key, index);
        index
    }

    fn trim(&mut self) {
        while self.bytes > self.budget {
            let tail = self.tail;
            if tail == NIL {
                break;
            }
            self.evict(tail);
        }
    }

    fn evict(&mut self, index: u32) {
        let key = self.node(index).key.clone();
        self.entries.remove(&key);
        self.detach(index);
        let bytes = self.node(index).bytes;
        self.bytes = self.bytes.saturating_sub(bytes);
        self.nodes[index as usize] = None;
        self.free.push(index);
    }

    fn detach(&mut self, index: u32) {
        #[cfg(test)]
        {
            self.steps = self.steps.saturating_add(1);
        }
        let (prev, next) = {
            let node = self.node(index);
            (node.prev, node.next)
        };
        if prev == NIL {
            self.head = next;
        } else {
            self.node_mut(prev).next = next;
        }
        if next == NIL {
            self.tail = prev;
        } else {
            self.node_mut(next).prev = prev;
        }
        let node = self.node_mut(index);
        node.prev = NIL;
        node.next = NIL;
    }

    fn attach_front(&mut self, index: u32) {
        let head = self.head;
        {
            let node = self.node_mut(index);
            node.prev = NIL;
            node.next = head;
        }
        if head == NIL {
            self.tail = index;
        } else {
            self.node_mut(head).prev = index;
        }
        self.head = index;
    }

    fn node(&self, index: u32) -> &Node<K, V> {
        self.nodes[index as usize]
            .as_ref()
            .expect("cache node index is live")
    }

    fn node_mut(&mut self, index: u32) -> &mut Node<K, V> {
        self.nodes[index as usize]
            .as_mut()
            .expect("cache node index is live")
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub(crate) fn take_steps(&mut self) -> u64 {
        core::mem::take(&mut self.steps)
    }
}

pub(crate) struct ShapeCache {
    entries: LruCache<ShapeKey, std::sync::Arc<ShapedText>>,
}

impl ShapeCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: LruCache::new(SHAPE_CACHE_BUDGET),
        }
    }

    pub(crate) fn get(&mut self, key: &ShapeKey) -> Option<std::sync::Arc<ShapedText>> {
        self.entries.get(key).cloned()
    }

    pub(crate) fn insert(&mut self, key: ShapeKey, shaped: std::sync::Arc<ShapedText>) {
        let bytes = shaped.approx_bytes();
        self.entries.insert(key, shaped, bytes);
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.entries.bytes()
    }
}

pub(crate) struct TextLayout {
    pub layout: std::sync::Arc<GlyphLayout>,
    pub block: std::sync::Arc<TextBlock>,
    pub runs: SmallVec<[std::sync::Arc<[crate::paint::primitive::GlyphQuad]>; 1]>,
    pub pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
}

impl TextLayout {
    pub(crate) fn glyph_count(&self) -> usize {
        self.runs.iter().map(|quads| quads.len()).sum()
    }

    pub(crate) fn live_in(&self, glyph_atlas: &crate::text::atlas::GlyphAtlasPages) -> bool {
        if self.pages.is_empty() {
            glyph_atlas.atlas_epoch() == self.atlas_epoch
                && glyph_atlas.color_atlas_epoch() == self.color_atlas_epoch
        } else {
            glyph_atlas.pages_live(&self.pages)
        }
    }
}

const TEXT_LAYOUT_CACHE_BUDGET: usize = 24 * 1024 * 1024;
const PARAGRAPH_CACHE_BUDGET: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParagraphKey {
    block: TextLayoutKey,
    start: u32,
    end: u32,
}

impl ParagraphKey {
    pub(crate) fn new(block: TextLayoutKey, start: usize, end: usize) -> Self {
        Self {
            block,
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }
}

pub(crate) struct TextCache {
    entries: LruCache<TextLayoutKey, std::sync::Arc<TextLayout>>,
    paragraphs: LruCache<ParagraphKey, std::sync::Arc<ParagraphLayout>>,
}

impl TextCache {
    pub(crate) fn new() -> Self {
        Self::with_budget(TEXT_LAYOUT_CACHE_BUDGET)
    }

    fn with_budget(budget: usize) -> Self {
        Self {
            entries: LruCache::new(budget),
            paragraphs: LruCache::new(PARAGRAPH_CACHE_BUDGET),
        }
    }

    pub(crate) fn get(&mut self, key: &TextLayoutKey) -> Option<std::sync::Arc<TextLayout>> {
        self.entries.get(key).cloned()
    }

    pub(crate) fn insert(&mut self, key: TextLayoutKey, layout: std::sync::Arc<TextLayout>) {
        let block = std::sync::Arc::clone(&layout.block);
        for (index, paragraph) in block.paragraphs().iter().enumerate() {
            let Some(paragraph_layout) = block.paragraph_layout(index) else {
                continue;
            };
            let paragraph_key = ParagraphKey::new(key, paragraph.text.start, paragraph.text.end);
            let bytes = size_of::<ParagraphLayout>()
                + paragraph_layout.lines().count() * size_of::<crate::text::shape::LayoutLine>()
                + paragraph_layout.paragraph().text.len();
            self.paragraphs
                .insert(paragraph_key, std::sync::Arc::new(paragraph_layout), bytes);
        }
        let bytes = text_layout_bytes(&layout);
        self.entries.insert(key, layout, bytes);
    }

    #[cfg(test)]
    pub(crate) fn get_paragraph(
        &mut self,
        key: &ParagraphKey,
    ) -> Option<std::sync::Arc<ParagraphLayout>> {
        self.paragraphs.get(key).cloned()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.paragraphs.clear();
    }

    #[cfg(test)]
    pub(crate) fn paragraph_len(&self) -> usize {
        self.paragraphs.len()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn text_layout_bytes(value: &TextLayout) -> usize {
    let layout = &value.layout;
    let mut glyphs = 0usize;
    let mut items = 0usize;
    let mut decorations = 0usize;
    let mut backgrounds = 0usize;
    for line in &layout.lines {
        items += line.items.len();
        decorations += line.decorations.len();
        backgrounds += line.backgrounds.len();
        for item in &line.items {
            if let LayoutItem::GlyphRun(run) = item {
                glyphs += run.glyphs.len();
            }
        }
    }
    let layout_bytes = size_of::<GlyphLayout>()
        + layout.text.len()
        + layout.lines.len() * size_of::<crate::text::shape::LayoutLine>()
        + items * size_of::<crate::text::shape::LayoutItem>()
        + glyphs * (size_of::<crate::text::shape::LayoutGlyph>() + 40)
        + decorations * size_of::<crate::text::shape::LayoutDecoration>()
        + backgrounds * size_of::<crate::text::shape::LayoutSpan>();
    let quads: usize = value.runs.iter().map(|quads| quads.len()).sum();
    layout_bytes
        + value.runs.len() * size_of::<std::sync::Arc<[crate::paint::primitive::GlyphQuad]>>()
        + quads * 24
        + value.pages.len() * size_of::<crate::text::atlas::GlyphPageRef>()
}

#[cfg(test)]
mod tests {
    use super::{LruCache, ParagraphKey, TextCache, TextLayout};
    use crate::{
        math::{DevicePixelRatio, LogicalPx, px},
        text::{
            TextContent, TextStylePatch,
            keys::{LayoutKey, ShapeKey, TextLayoutKey},
        },
    };

    fn style() -> TextStylePatch {
        TextStylePatch::new(px(16.0))
    }

    fn layout_key(text: &str, width: f32, font_stack_version: u32) -> LayoutKey {
        let content = TextContent::new(text, style());
        let key = ShapeKey::new(&content, font_stack_version);
        LayoutKey::new(key, px(width), &style().resolved())
    }

    fn render(text: &str) -> std::sync::Arc<TextLayout> {
        let layout = crate::text::block::test_single_line_layout(text);
        let block = crate::text::block::TextBlock::new(std::sync::Arc::clone(&layout));
        std::sync::Arc::new(TextLayout {
            layout,
            block,
            runs: smallvec::smallvec![std::sync::Arc::from(
                vec![crate::paint::primitive::GlyphQuad::BLANK].into_boxed_slice()
            )],
            pages: smallvec::SmallVec::new(),
            atlas_epoch: 1,
            color_atlas_epoch: 1,
        })
    }

    fn render_key(
        text: &str,
        width: f32,
        scale: DevicePixelRatio,
        size: LogicalPx,
        subpixel: u8,
    ) -> TextLayoutKey {
        TextLayoutKey::new(layout_key(text, width, 1), scale, size, subpixel)
    }

    fn aligned_render_key(
        text: &str,
        width: f32,
        alignment: crate::text::TextAlign,
    ) -> TextLayoutKey {
        let content = TextContent::new(text, style());
        let aligned = style().with_alignment(alignment);
        let layout = LayoutKey::new(ShapeKey::new(&content, 1), px(width), &aligned.resolved());
        TextLayoutKey::new(layout, DevicePixelRatio::ONE, px(16.0), 0)
    }

    #[test]
    fn lru_get_moves_hits_to_the_front_in_constant_steps() {
        let mut cache: LruCache<u32, u32> = LruCache::new(1024);
        for key in 0..8u32 {
            cache.insert(key, key, 8);
        }
        let _ = cache.take_steps();
        for key in 0..8u32 {
            assert_eq!(cache.get(&key), Some(&key));
        }
        let steps = cache.take_steps();
        assert!(steps <= 8 * 2, "命中路径必须是 O(1)（8 次命中 {steps} 步）");
    }

    #[test]
    fn lru_evicts_by_bytes_from_the_tail() {
        let mut cache: LruCache<u32, u32> = LruCache::new(32);
        cache.insert(1, 1, 16);
        cache.insert(2, 2, 16);
        cache.insert(3, 3, 16);
        assert!(cache.get(&1).is_none(), "最旧条目必须被字节预算淘汰");
        assert_eq!(cache.bytes(), 32);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn text_cache_hits_only_the_exact_render_key() {
        let mut cache = TextCache::new();
        let key = render_key("hello", 120.0, DevicePixelRatio::ONE, px(16.0), 0);
        cache.insert(key, render("hello"));
        assert!(cache.get(&key).is_some());
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.paragraph_len(), 1, "插入布局必须登记段落条目");
        let paragraph_key = ParagraphKey::new(key, 0, 5);
        assert!(
            cache.get_paragraph(&paragraph_key).is_some(),
            "同块同范围的段落必须命中"
        );
        assert!(
            cache.get_paragraph(&ParagraphKey::new(key, 0, 4)).is_none(),
            "段落范围必须进键"
        );
        assert!(
            cache
                .get(&render_key(
                    "hello",
                    121.0,
                    DevicePixelRatio::ONE,
                    px(16.0),
                    0
                ))
                .is_none(),
            "宽度必须进布局键（不做量化）"
        );
        assert!(
            cache
                .get(&render_key(
                    "hello",
                    120.0,
                    DevicePixelRatio::new(2.0).expect("2x"),
                    px(16.0),
                    0
                ))
                .is_none(),
            "DPR 必须进渲染键"
        );
        assert!(
            cache
                .get(&render_key(
                    "hello",
                    120.0,
                    DevicePixelRatio::ONE,
                    px(24.0),
                    0
                ))
                .is_none(),
            "字体物理尺寸（ppem）必须进渲染键"
        );
        assert!(
            cache
                .get(&render_key(
                    "hello",
                    120.0,
                    DevicePixelRatio::ONE,
                    px(16.0),
                    1
                ))
                .is_none(),
            "亚像素相位必须进渲染键"
        );
        let other_stack = TextLayoutKey::new(
            layout_key("hello", 120.0, 2),
            DevicePixelRatio::ONE,
            px(16.0),
            0,
        );
        assert!(cache.get(&other_stack).is_none(), "字体栈版本必须进键");
        assert!(
            cache
                .get(&render_key(
                    "world",
                    120.0,
                    DevicePixelRatio::ONE,
                    px(16.0),
                    0
                ))
                .is_none(),
            "文本变化必须进键（ShapeKey）"
        );
        assert!(
            cache
                .get(&aligned_render_key(
                    "hello",
                    120.0,
                    crate::text::TextAlign::Center
                ))
                .is_none(),
            "对齐必须进布局键"
        );
        assert!(
            cache.get(&key).is_some(),
            "同输入重复查询必须命中（LRU 不淘汰）"
        );
    }

    #[test]
    fn text_cache_entry_carries_page_identity() {
        let mut cache = TextCache::new();
        let key = render_key("hello", 120.0, DevicePixelRatio::ONE, px(16.0), 0);
        let pages: smallvec::SmallVec<[crate::text::atlas::GlyphPageRef; 2]> =
            smallvec::smallvec![crate::text::atlas::GlyphPageRef {
                atlas: crate::paint::atlas::AtlasKind::Glyph,
                page: 1,
                epoch: 7,
            }];
        let block_layout = crate::text::block::test_single_line_layout("hello");
        let block = crate::text::block::TextBlock::new(std::sync::Arc::clone(&block_layout));
        let value = std::sync::Arc::new(TextLayout {
            layout: block_layout,
            block,
            runs: smallvec::smallvec![std::sync::Arc::from(
                vec![crate::paint::primitive::GlyphQuad::BLANK].into_boxed_slice()
            )],
            pages: pages.clone(),
            atlas_epoch: 0,
            color_atlas_epoch: 0,
        });
        cache.insert(key, std::sync::Arc::clone(&value));
        let hit = cache.get(&key).expect("命中");
        assert_eq!(hit.pages, pages, "缓存条目必须携带页身份（页 epoch 校验）");
        assert_eq!(value.glyph_count(), 1);
    }

    #[test]
    fn text_cache_budget_evicts_and_rebuilds_entries() {
        let mut cache = TextCache::with_budget(1024);
        let anchor_text = "anchor entry";
        let anchor = render_key(anchor_text, 120.0, DevicePixelRatio::ONE, px(16.0), 0);
        cache.insert(anchor, render(anchor_text));
        assert!(cache.get(&anchor).is_some(), "前置：锚点条目必须命中");
        for index in 0..64u32 {
            let text = format!("filler entry {index}");
            let key = render_key(&text, 120.0, DevicePixelRatio::ONE, px(16.0), 0);
            cache.insert(key, render(&text));
        }
        assert!(
            cache.get(&anchor).is_none(),
            "字节预算必须淘汰最旧条目（{} 条在缓存）",
            cache.len()
        );
        assert!(cache.len() < 65, "预算内不得保留全部条目");
        cache.insert(anchor, render(anchor_text));
        assert!(
            cache.get(&anchor).is_some(),
            "淘汰后重建同键条目必须可直接命中"
        );
    }
}
