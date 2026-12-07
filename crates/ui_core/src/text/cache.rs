use std::{hash::Hash, mem::size_of};

use smallvec::SmallVec;

pub(crate) use crate::text::keys::ShapeKey;
use crate::text::{
    block::{ParagraphContentKey, ParagraphLayout, TextBlock},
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
    pub block: std::sync::Arc<TextBlock>,
    pub pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
}

impl TextLayout {
    pub(crate) fn glyph_count(&self) -> usize {
        let mut count = 0usize;
        if let Some((_, runs)) = self.block.whole_painted() {
            return runs.iter().map(|run| run.quads.len()).sum();
        }
        for index in 0..self.block.paragraph_count() {
            if let Some(paint) = self.block.paint(index) {
                count += paint.runs.iter().map(|run| run.quads.len()).sum::<usize>();
            }
        }
        count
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

pub(crate) struct TextCache {
    entries: LruCache<TextLayoutKey, std::sync::Arc<TextLayout>>,
    paragraphs: LruCache<ParagraphContentKey, std::sync::Arc<ParagraphLayout>>,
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
        let bytes = text_layout_bytes(&layout);
        self.entries.insert(key, layout, bytes);
    }

    pub(crate) fn insert_paragraph(&mut self, paragraph: &std::sync::Arc<ParagraphLayout>) {
        let bytes = size_of::<ParagraphLayout>()
            + paragraph.line_count() * size_of::<crate::text::shape::LayoutLine>()
            + paragraph.shaped().text().len();
        self.paragraphs
            .insert(paragraph.key(), std::sync::Arc::clone(paragraph), bytes);
    }

    pub(crate) fn get_paragraph(
        &mut self,
        key: &ParagraphContentKey,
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
    pub(crate) fn paragraph_bytes(&self) -> usize {
        self.paragraphs.bytes()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn text_layout_bytes(value: &TextLayout) -> usize {
    let block = &value.block;
    let mut bytes = size_of::<TextBlock>()
        + block.text().len()
        + block.approx_paragraph_bytes()
        + block.paragraph_count() * size_of::<crate::text::block::Paragraph>();
    for index in 0..block.paragraph_count() {
        if let Some(paint) = block.paint(index) {
            bytes += paint.runs.len() * size_of::<crate::text::RunHeader>();
            for run in &paint.runs {
                bytes += run.quads.len() * size_of::<crate::paint::primitive::GlyphQuad>();
            }
        }
    }
    if let Some((layout, runs)) = block.whole_painted() {
        let mut glyphs = 0usize;
        let mut items = 0usize;
        for line in &layout.lines {
            items += line.items.len();
            for item in &line.items {
                if let LayoutItem::GlyphRun(run) = item {
                    glyphs += run.glyphs.len();
                }
            }
        }
        bytes += size_of::<GlyphLayout>()
            + layout.text.len()
            + layout.lines.len() * size_of::<crate::text::shape::LayoutLine>()
            + items * size_of::<crate::text::shape::LayoutItem>()
            + glyphs * size_of::<crate::text::shape::LayoutGlyph>();
        bytes += std::mem::size_of_val(runs);
        for run in runs {
            bytes += run.quads.len() * size_of::<crate::paint::primitive::GlyphQuad>();
        }
    }
    bytes + value.pages.len() * size_of::<crate::text::atlas::GlyphPageRef>()
}

#[cfg(test)]
mod tests {
    use super::{LruCache, TextCache, TextLayout};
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
        let block = crate::text::block::test_block_with_blank_run(text, px(120.0));
        std::sync::Arc::new(TextLayout {
            block,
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
        assert_eq!(cache.paragraph_len(), 0, "块视图不带段落列表时不得登记段落");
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
        let block = crate::text::block::test_block_with_blank_run("hello", px(120.0));
        let value = std::sync::Arc::new(TextLayout {
            block,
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

    fn paragraph_key(text: &str, width: f32) -> crate::text::block::ParagraphContentKey {
        use crate::text::{ResolvedTextStyle, TextContent, TextStylePatch};
        let content = TextContent::new(text, TextStylePatch::new(px(16.0)));
        let style = ResolvedTextStyle::new(&content.style, content.runs());
        crate::text::block::ParagraphContentKey::new(
            &content,
            1,
            px(width),
            &style,
            DevicePixelRatio::ONE,
        )
    }

    #[test]
    fn text_cache_registers_and_hits_independent_paragraph_keys() {
        let mut cache = TextCache::new();
        let key = render_key("hello", 120.0, DevicePixelRatio::ONE, px(16.0), 0);
        let paragraph = crate::text::block::test_paragraph_layout(
            paragraph_key("hello", 120.0),
            "hello",
            &[core::ops::Range { start: 0, end: 5 }],
        );
        cache.insert_paragraph(&paragraph);
        let value = std::sync::Arc::new(TextLayout {
            block: crate::text::block::test_block_with_blank_run("hello", px(120.0)),
            pages: smallvec::SmallVec::new(),
            atlas_epoch: 1,
            color_atlas_epoch: 1,
        });
        cache.insert(key, value);
        assert_eq!(cache.paragraph_len(), 1);
        assert!(
            cache
                .get_paragraph(&paragraph_key("hello", 120.0))
                .is_some(),
            "同段内容/宽度/对齐/字体栈/DPR 必须命中"
        );
        assert!(
            cache
                .get_paragraph(&paragraph_key("hello", 121.0))
                .is_none(),
            "段落宽度必须进键"
        );
        assert!(
            cache
                .get_paragraph(&paragraph_key("other", 120.0))
                .is_none(),
            "段落文本必须进键"
        );
    }

    #[test]
    fn paragraph_cache_residency_budget_and_hit_costs_are_measured() {
        use core::ops::Range;
        let mut cache = TextCache::new();
        let started = std::time::Instant::now();
        let inserted = 20_000usize;
        for index in 0..inserted {
            let text = format!("段落{index:05} 内容测试 abc");
            let paragraph = crate::text::block::test_paragraph_layout(
                paragraph_key(&text, 120.0),
                &text,
                &[Range {
                    start: 0,
                    end: text.len(),
                }],
            );
            cache.insert_paragraph(&paragraph);
        }
        let insert_elapsed = started.elapsed();
        let bytes = cache.paragraph_bytes();
        let resident = cache.paragraph_len();
        assert!(
            bytes <= super::PARAGRAPH_CACHE_BUDGET,
            "段落缓存驻留 {bytes} B 超过预算 {} B",
            super::PARAGRAPH_CACHE_BUDGET
        );
        assert!(resident < inserted, "超预算必须淘汰：{resident}/{inserted}");
        let hit_started = std::time::Instant::now();
        let mut hits = 0usize;
        for index in (inserted - 500)..inserted {
            let text = format!("段落{index:05} 内容测试 abc");
            if cache.get_paragraph(&paragraph_key(&text, 120.0)).is_some() {
                hits += 1;
            }
        }
        let hit_elapsed = hit_started.elapsed();
        eprintln!(
            "M4-05c paragraph-cache inserted={inserted} insert={insert_elapsed:?} resident={resident} bytes={bytes} budget={} hits={hits}/500 hit_500={hit_elapsed:?}",
            super::PARAGRAPH_CACHE_BUDGET
        );
        assert!(hits > 0, "最近段落必须仍驻留");
    }
}
