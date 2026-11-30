use std::{hash::Hash, mem::size_of};

use smallvec::SmallVec;

pub(crate) use crate::text::keys::ShapeKey;
use crate::text::{
    keys::{GlyphDataKey, LayoutKey},
    shape::{GlyphLayout, LayoutItem, ShapedText},
};

const SHAPE_CACHE_BUDGET: usize = 8 * 1024 * 1024;
const LAYOUT_CACHE_BUDGET: usize = 16 * 1024 * 1024;
const GLYPH_CACHE_BUDGET: usize = 8 * 1024 * 1024;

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

pub(crate) struct GlyphText {
    pub layout: std::sync::Arc<GlyphLayout>,
    pub runs: SmallVec<[std::sync::Arc<[crate::paint::primitive::GlyphQuad]>; 1]>,
    pub pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
}

impl GlyphText {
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

pub(crate) struct TextCache {
    layouts: LruCache<LayoutKey, std::sync::Arc<GlyphLayout>>,
    glyphs: LruCache<GlyphDataKey, std::sync::Arc<GlyphText>>,
}

impl TextCache {
    pub(crate) fn new() -> Self {
        Self::with_budgets(LAYOUT_CACHE_BUDGET, GLYPH_CACHE_BUDGET)
    }

    fn with_budgets(layout_budget: usize, glyph_budget: usize) -> Self {
        Self {
            layouts: LruCache::new(layout_budget),
            glyphs: LruCache::new(glyph_budget),
        }
    }

    pub(crate) fn get_layout(&mut self, key: &LayoutKey) -> Option<std::sync::Arc<GlyphLayout>> {
        self.layouts.get(key).cloned()
    }

    pub(crate) fn insert_layout(&mut self, key: LayoutKey, layout: std::sync::Arc<GlyphLayout>) {
        let bytes = layout_bytes(&layout);
        self.layouts.insert(key, layout, bytes);
    }

    pub(crate) fn get_glyphs(&mut self, key: &GlyphDataKey) -> Option<std::sync::Arc<GlyphText>> {
        self.glyphs.get(key).cloned()
    }

    pub(crate) fn insert_glyphs(&mut self, key: GlyphDataKey, text: std::sync::Arc<GlyphText>) {
        let bytes = glyph_bytes(&text);
        self.glyphs.insert(key, text, bytes);
    }

    pub(crate) fn clear(&mut self) {
        self.layouts.clear();
        self.glyphs.clear();
    }

    #[cfg(test)]
    pub(crate) fn layout_len(&self) -> usize {
        self.layouts.len()
    }

    #[cfg(test)]
    pub(crate) fn glyph_len(&self) -> usize {
        self.glyphs.len()
    }
}

fn layout_bytes(layout: &GlyphLayout) -> usize {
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
    size_of::<GlyphLayout>()
        + layout.text.len()
        + layout.lines.len() * size_of::<crate::text::shape::LayoutLine>()
        + items * size_of::<crate::text::shape::LayoutItem>()
        + glyphs * (size_of::<crate::text::shape::LayoutGlyph>() + 40)
        + decorations * size_of::<crate::text::shape::LayoutDecoration>()
        + backgrounds * size_of::<crate::text::shape::LayoutSpan>()
}

fn glyph_bytes(text: &GlyphText) -> usize {
    let glyphs: usize = text.runs.iter().map(|quads| quads.len()).sum();
    text.runs.len() * size_of::<std::sync::Arc<[crate::paint::primitive::GlyphQuad]>>()
        + glyphs * 24
        + text.pages.len() * size_of::<crate::text::atlas::GlyphPageRef>()
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::{GlyphText, LruCache, TextCache};
    use crate::{
        math::{DevicePixelRatio, px},
        text::{
            TextContent, TextStylePatch,
            keys::{GlyphDataKey, LayoutKey, ShapeKey},
            shape::ShapedText,
        },
    };

    fn style() -> TextStylePatch {
        TextStylePatch::new(px(16.0))
    }

    fn layout_key(text: &str, width: f32) -> LayoutKey {
        let content = TextContent::new(text, style());
        let key = ShapeKey::new(&content, 1);
        LayoutKey::new(key, px(width), &style().resolved())
    }

    fn shaped(text: &str) -> std::sync::Arc<ShapedText> {
        std::sync::Arc::new(ShapedText::blank_for_text_test(
            smol_str::SmolStr::new(text),
            style().resolved(),
        ))
    }

    fn cached_layout(text: &str) -> std::sync::Arc<crate::text::shape::GlyphLayout> {
        std::sync::Arc::new(crate::text::shape::GlyphLayout::unlaid(shaped(text)))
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
    fn layout_cache_is_shared_per_exact_width() {
        let mut cache = TextCache::new();
        let key = layout_key("hello", 120.0);
        cache.insert_layout(key, cached_layout("hello"));
        assert!(cache.get_layout(&key).is_some());
        assert_eq!(cache.layout_len(), 1);
        let wider = layout_key("hello", 121.0);
        assert!(
            cache.get_layout(&wider).is_none(),
            "宽度是布局键的一部分（不做量化）"
        );
    }

    #[test]
    fn glyph_cache_entries_carry_page_identity() {
        let mut cache = TextCache::new();
        let layout = layout_key("hello", 120.0);
        let key = GlyphDataKey::new(layout, DevicePixelRatio::ONE, px(16.0), 0);
        let pages: smallvec::SmallVec<[crate::text::atlas::GlyphPageRef; 2]> =
            smallvec::smallvec![crate::text::atlas::GlyphPageRef {
                atlas: crate::paint::atlas::AtlasKind::Glyph,
                page: 1,
                epoch: 7,
            }];
        let value = std::sync::Arc::new(GlyphText {
            layout: cached_layout("hello"),
            runs: smallvec::smallvec![std::sync::Arc::from(
                vec![crate::paint::primitive::GlyphQuad::BLANK].into_boxed_slice()
            )],
            pages: pages.clone(),
            atlas_epoch: 0,
            color_atlas_epoch: 0,
        });
        cache.insert_glyphs(key, std::sync::Arc::clone(&value));
        let hit = cache.get_glyphs(&key).expect("命中");
        assert_eq!(hit.pages, pages, "缓存条目必须携带页身份（页 epoch 校验）");
        assert_eq!(value.glyph_count(), 1);
        assert!(
            size_of::<GlyphText>() <= 96,
            "GlyphText 必须紧凑（实际 {} B）",
            size_of::<GlyphText>()
        );
    }

    #[test]
    fn text_cache_budget_evicts_both_tiers() {
        let mut cache = TextCache::with_budgets(64, 64);
        for index in 0..8u32 {
            let text = format!("line {index}");
            let key = layout_key(&text, 120.0);
            let layout = cached_layout(&text);
            cache.insert_layout(key, std::sync::Arc::clone(&layout));
            let glyph = GlyphDataKey::new(key, DevicePixelRatio::ONE, px(16.0), 0);
            cache.insert_glyphs(
                glyph,
                std::sync::Arc::new(GlyphText {
                    layout,
                    runs: smallvec::smallvec![std::sync::Arc::from(
                        vec![crate::paint::primitive::GlyphQuad::BLANK].into_boxed_slice()
                    )],
                    pages: smallvec::SmallVec::new(),
                    atlas_epoch: 0,
                    color_atlas_epoch: 0,
                }),
            );
        }
        assert!(
            cache.layout_len() < 8 && cache.glyph_len() < 8,
            "字节预算对两级都生效（layout {} glyph {}）",
            cache.layout_len(),
            cache.glyph_len()
        );
    }
}
