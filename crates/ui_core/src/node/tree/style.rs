use smallvec::SmallVec;

use super::{Node, NodeKindTag, NodeTree};
use crate::{
    node::id::NodeId,
    paint::{
        color::Color,
        style::{Cursor, StylePatch},
    },
    style::computed::{ComputedStyle, FieldMask, InheritedText},
    text::TextStylePatch,
};

pub(crate) const INITIAL_STYLE_EPOCH: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StyleResolveStats {
    pub resolved_nodes: usize,
    pub propagated_nodes: usize,
    pub paint_marked: usize,
    pub text_marked: usize,
    pub a11y_marked: usize,
}

pub(crate) struct StyleWrite {
    pub node: NodeId,
    pub previous: ComputedStyle,
}

pub(crate) struct StyleState {
    pub computed: Vec<Option<Box<ComputedStyle>>>,
    pub resolved_epoch: Vec<u32>,
    pub value_masks: Vec<u16>,
    pub subtree_override_counts: Vec<SubtreeOverrideCounts>,
    pub epoch: u32,
    pub writes: Vec<StyleWrite>,
    pub write_marks: Vec<u32>,
    pub write_round: u32,
    pub resolve: StyleResolveStats,
    pub bound_nodes: usize,
}

impl StyleState {
    pub(crate) fn new() -> Self {
        Self {
            computed: vec![None],
            resolved_epoch: vec![0],
            value_masks: vec![0],
            subtree_override_counts: vec![SubtreeOverrideCounts::default()],
            epoch: INITIAL_STYLE_EPOCH,
            writes: Vec::new(),
            write_marks: vec![0],
            write_round: 1,
            resolve: StyleResolveStats::default(),
            bound_nodes: 0,
        }
    }
}

impl Default for StyleState {
    fn default() -> Self {
        Self::new()
    }
}

fn bump_style_epoch(tree: &mut NodeTree) {
    tree.style.epoch = if tree.style.epoch < INITIAL_STYLE_EPOCH {
        INITIAL_STYLE_EPOCH
    } else {
        tree.style.epoch.wrapping_add(1)
    };
    if tree.style.epoch == 0 {
        tree.style.epoch = INITIAL_STYLE_EPOCH;
    }
}

pub(crate) fn structure_changed(tree: &mut NodeTree) {
    bump_style_epoch(tree);
}

pub(crate) fn note_write(tree: &mut NodeTree, node: NodeId) -> bool {
    if tree.get(node).is_err() {
        return false;
    }
    let index = node.index() as usize;
    if tree.style.write_marks.len() <= index {
        tree.style.write_marks.resize(index + 1, 0);
    }
    if tree.style.write_marks[index] == tree.style.write_round {
        bump_style_epoch(tree);
        return true;
    }
    tree.style.write_marks[index] = tree.style.write_round;
    let previous = resolve_computed(tree, node);
    tree.style.writes.push(StyleWrite { node, previous });
    bump_style_epoch(tree);
    true
}

pub(crate) fn resolve(tree: &mut NodeTree) -> StyleResolveStats {
    let mut stats = StyleResolveStats::default();
    let writes = std::mem::take(&mut tree.style.writes);
    tree.style.write_round = tree.style.write_round.wrapping_add(1);
    if tree.style.write_round == 0 {
        tree.style.write_round = 1;
        tree.style.write_marks.fill(0);
    }
    for write in writes {
        if tree.get(write.node).is_err() {
            continue;
        }
        let next = resolve_computed(tree, write.node);
        stats.resolved_nodes += 1;
        let candidates = write.previous.overrides | next.overrides;
        let changed = if candidates.is_empty() {
            FieldMask::empty()
        } else {
            next.changed(&write.previous, candidates)
        };
        store_computed(tree, write.node, next.clone());
        if changed.is_empty() {
            continue;
        }
        if changed.contains(FieldMask::ENABLED) {
            propagate_enabled(
                tree,
                write.node,
                write.previous.enabled_value(),
                next.enabled_value(),
                &mut stats,
            );
        }
        let revivable = changed & !FieldMask::ENABLED;
        if !revivable.is_empty() {
            propagate(tree, write.node, revivable, &next, &mut stats);
        }
    }
    tree.style.resolve = stats;
    stats
}

fn propagate(
    tree: &mut NodeTree,
    root: NodeId,
    fields: FieldMask,
    source: &ComputedStyle,
    stats: &mut StyleResolveStats,
) {
    let mut stack: SmallVec<[(NodeId, FieldMask, bool, bool); 32]> = SmallVec::new();
    stack.push((root, fields, true, source.visible_value()));
    while let Some((node, requested, descend, inherited_visible)) = stack.pop() {
        let mut active = requested;
        if node != root {
            active.remove(style_value_mask(tree, node));
            if active.is_empty() {
                continue;
            }
        }
        let Ok(kind) = tree.get(node).map(Node::kind_tag) else {
            continue;
        };
        let visible = if node == root {
            inherited_visible
        } else {
            declared_visible(tree, node).unwrap_or(inherited_visible)
        };
        let consumes_foreground =
            foreground_consumer(tree, node, kind) && active.contains(FieldMask::FOREGROUND);
        let consumes_text = matches!(kind, NodeKindTag::Text) && active.intersects(FieldMask::TEXT);
        if consumes_foreground || consumes_text {
            materialize(tree, node);
        }
        if consumes_foreground || consumes_text || is_materialized(tree, node) {
            let overrides = tree.get(node).map_or_else(
                |_| FieldMask::empty(),
                |target| target.style_patch().overrides(),
            );
            if !is_materialized(tree, node) {
                materialize(tree, node);
            }
            if let Some(entry) = computed_entry(tree, node) {
                entry.copy_from(source, active);
                entry.overrides = overrides;
            }
        }
        mark_propagated(tree, node, kind, active, stats);
        stats.propagated_nodes += 1;
        if !descend {
            continue;
        }
        let children: SmallVec<[NodeId; 8]> = tree.children_ids(node).collect();
        for child in children {
            let child_visible = declared_visible(tree, child).unwrap_or(visible);
            if !child_visible && !subtree_visible_override(tree, child) {
                if active.contains(FieldMask::VISIBLE) {
                    stack.push((child, FieldMask::VISIBLE, false, false));
                }
                continue;
            }
            stack.push((child, active, true, child_visible));
        }
    }
}

fn declared_visible(tree: &NodeTree, node: NodeId) -> Option<bool> {
    if !style_value_mask(tree, node).contains(FieldMask::VISIBLE) {
        return None;
    }
    tree.get(node)
        .ok()
        .and_then(|target| crate::style::computed::visible_declaration(target.style_patch()))
}

fn propagate_enabled(
    tree: &mut NodeTree,
    root: NodeId,
    old_enabled: bool,
    new_enabled: bool,
    stats: &mut StyleResolveStats,
) {
    let mut stack: SmallVec<[(NodeId, bool, bool); 32]> = SmallVec::new();
    stack.push((root, old_enabled, new_enabled));
    while let Some((node, mut old_value, mut new_value)) = stack.pop() {
        if node != root
            && let Ok(target) = tree.get(node)
            && let Some(declared) =
                crate::style::computed::enabled_declaration(target.style_patch())
        {
            old_value &= declared;
            new_value &= declared;
        }
        if old_value == new_value {
            continue;
        }
        materialize(tree, node);
        if let Some(entry) = computed_entry(tree, node) {
            entry.enabled = crate::style::computed::CascadeValue::Value(new_value);
        }
        stats.propagated_nodes += 1;
        if tree.mark_a11y(node) {
            stats.a11y_marked += 1;
        }
        let children: SmallVec<[NodeId; 8]> = tree.children_ids(node).collect();
        for child in children {
            stack.push((child, old_value, new_value));
        }
    }
}

fn foreground_consumer(tree: &NodeTree, node: NodeId, kind: NodeKindTag) -> bool {
    match kind {
        NodeKindTag::Text | NodeKindTag::Geometry => true,
        NodeKindTag::Image => tree.get(node).is_ok_and(|target| {
            target.kind().image().is_some_and(|image| {
                image.tint() == crate::node::image::ImageTint::FollowForeground
            })
        }),
        _ => false,
    }
}

fn mark_propagated(
    tree: &mut NodeTree,
    node: NodeId,
    kind: NodeKindTag,
    active: FieldMask,
    stats: &mut StyleResolveStats,
) {
    if active.contains(FieldMask::FOREGROUND)
        && foreground_consumer(tree, node, kind)
        && tree.mark_paint(node)
    {
        stats.paint_marked += 1;
    }
    if active.intersects(FieldMask::TEXT) && matches!(kind, NodeKindTag::Text) {
        tree.mark_text_dirty(node);
        tree.mark_text_layout_dirty(node);
        if tree.mark_paint(node) {
            stats.paint_marked += 1;
        }
        if tree.mark_a11y(node) {
            stats.a11y_marked += 1;
        }
        stats.text_marked += 1;
    }
    if active.contains(FieldMask::VISIBLE) && tree.mark_a11y(node) {
        stats.a11y_marked += 1;
    }
}

pub(crate) fn style_value_mask(tree: &NodeTree, node: NodeId) -> FieldMask {
    tree.style
        .value_masks
        .get(node.index() as usize)
        .copied()
        .map_or_else(FieldMask::empty, FieldMask::from_bits_retain)
}

pub(crate) fn set_value_mask(tree: &mut NodeTree, node: NodeId, mask: FieldMask) {
    let index = node.index() as usize;
    if tree.style.value_masks.len() <= index {
        tree.style.value_masks.resize(index + 1, 0);
    }
    tree.style.value_masks[index] = mask.bits();
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubtreeOverrideCounts {
    pub visible: u32,
    pub pointer_events: u32,
}

impl SubtreeOverrideCounts {
    #[must_use]
    pub(crate) fn of(patch: &StylePatch) -> Self {
        Self {
            visible: u32::from(revives_visible(patch)),
            pointer_events: u32::from(revives_pointer_events(patch)),
        }
    }

    fn is_empty(self) -> bool {
        self.visible == 0 && self.pointer_events == 0
    }
}

#[must_use]
pub(crate) fn revives_visible(patch: &StylePatch) -> bool {
    patch.visible == Some(true) && !patch.inherit.contains(FieldMask::VISIBLE)
}

#[must_use]
pub(crate) fn revives_pointer_events(patch: &StylePatch) -> bool {
    patch.pointer_events == Some(true) && !patch.inherit.contains(FieldMask::POINTER_EVENTS)
}

#[must_use]
pub(crate) fn subtree_override_total(tree: &NodeTree, node: NodeId) -> SubtreeOverrideCounts {
    tree.style
        .subtree_override_counts
        .get(node.index() as usize)
        .copied()
        .unwrap_or_default()
}

#[must_use]
pub(crate) fn subtree_visible_override(tree: &NodeTree, node: NodeId) -> bool {
    let total = subtree_override_total(tree, node);
    let own = tree
        .get(node)
        .is_ok_and(|target| revives_visible(target.style_patch()));
    total.visible > u32::from(own)
}

#[must_use]
pub(crate) fn subtree_pointer_events_override(tree: &NodeTree, node: NodeId) -> bool {
    let total = subtree_override_total(tree, node);
    let own = tree
        .get(node)
        .is_ok_and(|target| revives_pointer_events(target.style_patch()));
    total.pointer_events > u32::from(own)
}

pub(crate) fn note_override_declaration_change(
    tree: &mut NodeTree,
    node: NodeId,
    previous: SubtreeOverrideCounts,
) {
    let Some(target) = tree.arena.get(node) else {
        return;
    };
    let next = SubtreeOverrideCounts::of(target.style_patch());
    let delta = [
        i64::from(next.visible) - i64::from(previous.visible),
        i64::from(next.pointer_events) - i64::from(previous.pointer_events),
    ];
    if delta == [0, 0] {
        return;
    }
    adjust_chain(tree, node, delta);
}

pub(crate) fn attach_subtree_overrides(
    tree: &mut NodeTree,
    parent: NodeId,
    total: SubtreeOverrideCounts,
) {
    shift_subtree_overrides(tree, parent, total, 1);
}

pub(crate) fn detach_subtree_overrides(
    tree: &mut NodeTree,
    parent: NodeId,
    total: SubtreeOverrideCounts,
) {
    shift_subtree_overrides(tree, parent, total, -1);
}

fn shift_subtree_overrides(
    tree: &mut NodeTree,
    parent: NodeId,
    total: SubtreeOverrideCounts,
    sign: i64,
) {
    if total.is_empty() {
        return;
    }
    adjust_chain(
        tree,
        parent,
        [
            sign * i64::from(total.visible),
            sign * i64::from(total.pointer_events),
        ],
    );
}

fn adjust_chain(tree: &mut NodeTree, start: NodeId, delta: [i64; 2]) {
    adjust_override_counts(tree, start, delta);
    let mut cursor = tree.parent(start);
    while let Some(current) = cursor {
        adjust_override_counts(tree, current, delta);
        cursor = tree.parent(current);
    }
}

fn adjust_override_counts(tree: &mut NodeTree, node: NodeId, delta: [i64; 2]) {
    let index = node.index() as usize;
    if tree.style.subtree_override_counts.len() <= index {
        tree.style
            .subtree_override_counts
            .resize(index + 1, SubtreeOverrideCounts::default());
    }
    let counts = &mut tree.style.subtree_override_counts[index];
    counts.visible = apply_delta(counts.visible, delta[0]);
    counts.pointer_events = apply_delta(counts.pointer_events, delta[1]);
}

fn apply_delta(value: u32, delta: i64) -> u32 {
    if delta >= 0 {
        value.saturating_add(u32::try_from(delta).unwrap_or(u32::MAX))
    } else {
        value.saturating_sub(u32::try_from(-delta).unwrap_or(u32::MAX))
    }
}

fn is_materialized(tree: &NodeTree, node: NodeId) -> bool {
    tree.style
        .computed
        .get(node.index() as usize)
        .is_some_and(|slot| slot.is_some())
}

fn materialize(tree: &mut NodeTree, node: NodeId) {
    if is_fresh(tree, node) {
        return;
    }
    let computed = resolve_computed(tree, node);
    store_computed(tree, node, computed);
}

fn is_fresh(tree: &NodeTree, node: NodeId) -> bool {
    let index = node.index() as usize;
    tree.style.resolved_epoch.get(index).copied() == Some(tree.style.epoch)
        && tree
            .style
            .computed
            .get(index)
            .is_some_and(|slot| slot.is_some())
}

fn computed_at(tree: &NodeTree, node: NodeId) -> Option<&ComputedStyle> {
    tree.style
        .computed
        .get(node.index() as usize)
        .and_then(|slot| slot.as_deref())
}

fn computed_entry(tree: &mut NodeTree, node: NodeId) -> Option<&mut ComputedStyle> {
    tree.style
        .computed
        .get_mut(node.index() as usize)
        .and_then(|slot| slot.as_deref_mut())
}

fn store_computed(tree: &mut NodeTree, node: NodeId, style: ComputedStyle) {
    let index = node.index() as usize;
    if tree.style.computed.len() <= index {
        tree.style.computed.resize_with(index + 1, || None);
    }
    if tree.style.resolved_epoch.len() <= index {
        tree.style.resolved_epoch.resize(index + 1, 0);
    }
    match &mut tree.style.computed[index] {
        Some(slot) => **slot = style,
        None => tree.style.computed[index] = Some(Box::new(style)),
    }
    tree.style.resolved_epoch[index] = tree.style.epoch;
}

fn resolve_computed(tree: &NodeTree, node: NodeId) -> ComputedStyle {
    let mut path: SmallVec<[NodeId; 32]> = SmallVec::new();
    path.push(node);
    let mut base = None;
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if is_fresh(tree, current)
            && let Some(computed) = computed_at(tree, current)
        {
            base = Some(computed.clone());
            break;
        }
        path.push(current);
        cursor = tree.parent(current);
    }
    let mut style = base.unwrap_or_else(ComputedStyle::initial);
    for current in path.iter().rev() {
        if let Ok(target) = tree.get(*current) {
            style.apply_patch(target.style_patch());
        }
    }
    style
}

fn resolve_field<T: Copy>(
    tree: &NodeTree,
    node: NodeId,
    default: T,
    from_computed: impl Fn(&ComputedStyle) -> T,
    from_patch: impl Fn(&StylePatch) -> Option<T>,
) -> T {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if is_fresh(tree, current)
            && let Some(computed) = computed_at(tree, current)
        {
            return from_computed(computed);
        }
        if let Ok(target) = tree.get(current)
            && let Some(value) = from_patch(target.style_patch())
        {
            return value;
        }
        cursor = tree.parent(current);
    }
    default
}

pub(crate) fn effective_visible(tree: &NodeTree, node: NodeId) -> bool {
    resolve_field(tree, node, true, ComputedStyle::visible_value, |patch| {
        crate::style::computed::visible_declaration(patch)
    })
}

pub(crate) fn effective_enabled(tree: &NodeTree, node: NodeId) -> bool {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if is_fresh(tree, current)
            && let Some(computed) = computed_at(tree, current)
        {
            return computed.enabled_value();
        }
        if let Ok(target) = tree.get(current)
            && let Some(enabled) = crate::style::computed::enabled_declaration(target.style_patch())
            && !enabled
        {
            return false;
        }
        cursor = tree.parent(current);
    }
    true
}

pub(crate) fn effective_pointer_events(tree: &NodeTree, node: NodeId) -> bool {
    resolve_field(
        tree,
        node,
        true,
        ComputedStyle::pointer_events_value,
        crate::style::computed::pointer_events_declaration,
    )
}

pub(crate) fn effective_cursor(tree: &NodeTree, node: NodeId) -> Cursor {
    resolve_field(
        tree,
        node,
        Cursor::Default,
        ComputedStyle::cursor_value,
        declared_cursor,
    )
}

pub(crate) fn effective_foreground(tree: &mut NodeTree, node: NodeId) -> Option<Color> {
    if tree.style.epoch == INITIAL_STYLE_EPOCH {
        return None;
    }
    if !any_declared(tree, node, FieldMask::FOREGROUND) {
        return None;
    }
    materialize(tree, node);
    computed_at(tree, node).and_then(ComputedStyle::foreground_value)
}

pub(crate) fn effective_text_style(
    tree: &mut NodeTree,
    node: NodeId,
    base: &TextStylePatch,
) -> TextStylePatch {
    if tree.style.epoch == INITIAL_STYLE_EPOCH || !any_declared(tree, node, FieldMask::TEXT) {
        return base.clone();
    }
    materialize(tree, node);
    let Some(computed) = computed_at(tree, node) else {
        return base.clone();
    };
    apply_text_style(base, &computed.text)
}

fn any_declared(tree: &NodeTree, node: NodeId, fields: FieldMask) -> bool {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if is_fresh(tree, current)
            && let Some(computed) = computed_at(tree, current)
        {
            return if fields == FieldMask::FOREGROUND {
                computed.foreground_value().is_some()
            } else {
                text_has_value(&computed.text)
            };
        }
        if style_value_mask(tree, current).intersects(fields) {
            return true;
        }
        cursor = tree.parent(current);
    }
    false
}

fn text_has_value(text: &InheritedText) -> bool {
    matches!(text.family, crate::style::computed::CascadeValue::Value(_))
        || matches!(text.size, crate::style::computed::CascadeValue::Value(_))
        || matches!(text.weight, crate::style::computed::CascadeValue::Value(_))
        || matches!(text.stretch, crate::style::computed::CascadeValue::Value(_))
        || matches!(text.slant, crate::style::computed::CascadeValue::Value(_))
        || matches!(
            text.line_height,
            crate::style::computed::CascadeValue::Value(_)
        )
        || matches!(
            text.letter_spacing,
            crate::style::computed::CascadeValue::Value(_)
        )
}

fn apply_text_style(base: &TextStylePatch, text: &InheritedText) -> TextStylePatch {
    let mut style = base.clone();
    style.merge_inherited(text);
    style
}

fn declared_cursor(patch: &StylePatch) -> Option<Cursor> {
    if patch.inherit.contains(FieldMask::CURSOR) {
        None
    } else {
        patch.cursor
    }
}

#[cfg(test)]
mod tests {
    use super::{
        StyleResolveStats, computed_at, effective_enabled, effective_foreground,
        effective_pointer_events, effective_visible, is_fresh, materialize, resolve_computed,
    };
    use crate::{
        layout::hit_test::hit_test,
        math::{LogicalPoint, LogicalRect, px},
        node::{
            builder::NodeBuilder,
            dirty::DirtyFlags,
            id::NodeId,
            tree::{NodeTree, style::INITIAL_STYLE_EPOCH},
        },
        paint::{
            color::Color,
            geometry::GeometryId,
            style::{Cursor, StylePatch},
            style_builder::StyleBuilder,
        },
        style::computed::FieldMask,
        text::TextStylePatch,
    };

    fn mount(tree: &mut NodeTree, parent: NodeId) -> NodeId {
        NodeBuilder::boxed()
            .style(StyleBuilder::new().size(px(20.0), px(20.0)).build())
            .build(tree, parent)
            .expect("mount")
    }

    fn mount_text(tree: &mut NodeTree, parent: NodeId, text: &'static str) -> NodeId {
        NodeBuilder::text(text, TextStylePatch::new(px(12.0)))
            .build(tree, parent)
            .expect("mount text")
    }

    fn foreground(color: Color) -> StylePatch {
        StylePatch {
            foreground: Some(color),
            ..StylePatch::default()
        }
    }

    fn text_patch(patch: TextStylePatch) -> StylePatch {
        StylePatch {
            text: patch,
            ..StylePatch::default()
        }
    }

    #[test]
    fn foreground_propagates_to_text_and_geometry_consumers_only() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = mount(&mut tree, root);
        let text = mount_text(&mut tree, container, "x");
        let geometry = NodeBuilder::geometry(GeometryId::for_test(1, 1))
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
            .build(&mut tree, container)
            .expect("geometry");
        let sibling = mount(&mut tree, root);
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(container, foreground(Color::WHITE)));
        let stats = tree.resolve_styles();
        assert_eq!(stats.resolved_nodes, 1);
        assert_eq!(stats.propagated_nodes, 3, "容器 + 文本 + 几何");
        assert_eq!(stats.paint_marked, 2);
        assert_eq!(stats.text_marked, 0, "foreground 不得 reshape");
        let painted = tree.take_paint_work();
        assert!(painted.contains(&text));
        assert!(painted.contains(&geometry));
        assert!(!painted.contains(&container));
        assert!(
            !tree
                .get(sibling)
                .expect("sibling")
                .dirty()
                .contains(DirtyFlags::PAINT)
        );
        assert_eq!(tree.effective_foreground(text), Some(Color::WHITE));
        assert_eq!(tree.effective_foreground(geometry), Some(Color::WHITE));
        assert_eq!(tree.effective_foreground(sibling), None);
    }

    #[test]
    fn explicit_value_stops_propagation_for_its_subtree() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = mount(&mut tree, root);
        let inner = mount(&mut tree, outer);
        let text = mount_text(&mut tree, inner, "x");
        assert!(tree.set_style_patch(outer, foreground(Color::WHITE)));
        tree.resolve_styles();
        assert_eq!(tree.effective_foreground(text), Some(Color::WHITE));

        assert!(tree.set_style_patch(inner, foreground(Color::BLACK)));
        tree.resolve_styles();
        assert_eq!(tree.effective_foreground(text), Some(Color::BLACK));

        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(outer, foreground(Color::WHITE.with_opacity(0.5))));
        let stats = tree.resolve_styles();
        assert_eq!(stats.propagated_nodes, 1, "显式覆盖的子树整段剪掉");
        assert_eq!(
            tree.effective_foreground(text),
            Some(Color::BLACK),
            "祖先变化不得穿透显式覆盖"
        );
    }

    #[test]
    fn propagation_skips_display_none_subtrees() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let hidden = mount(&mut tree, root);
        let inner = mount(&mut tree, hidden);
        let text = mount_text(&mut tree, inner, "x");
        assert!(tree.set_style_patch(
            hidden,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(root, foreground(Color::WHITE)));
        let stats = tree.resolve_styles();
        assert_eq!(
            stats.propagated_nodes, 1,
            "display:none 子树必须整段跳过（只解析 write 根）"
        );
        assert_eq!(stats.paint_marked, 0);
        assert!(!is_fresh(&tree, inner), "隐藏子树的 computed 允许惰性重算");
        assert!(!is_fresh(&tree, text));
        assert_eq!(
            tree.effective_foreground(text),
            Some(Color::WHITE),
            "跳过传播不影响惰性求值的正确性"
        );
    }

    #[test]
    fn visible_propagation_touches_only_the_hidden_child_itself() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = mount(&mut tree, root);
        let inner = mount(&mut tree, outer);
        let text = mount_text(&mut tree, inner, "x");
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(
            root,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        let stats = tree.resolve_styles();
        assert_eq!(
            stats.propagated_nodes, 2,
            "VISIBLE 传播对隐藏子树只处理自身：root + outer"
        );
        assert_eq!(stats.a11y_marked, 2, "root 与隐藏子树的根都必须重投 a11y");
        assert!(!is_fresh(&tree, inner), "隐藏子树的内部不入队");
        assert!(!is_fresh(&tree, text));
    }

    #[test]
    fn a_reviving_descendant_keeps_the_hidden_subtree_propagating() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let hidden = mount(&mut tree, root);
        let skipped = mount_text(&mut tree, hidden, "s");
        let revived_branch = mount(&mut tree, hidden);
        let revived = mount(&mut tree, revived_branch);
        let revived_text = mount_text(&mut tree, revived, "r");
        assert!(tree.set_style_patch(
            hidden,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        assert!(tree.set_style_patch(
            revived,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(root, foreground(Color::WHITE)));
        let stats = tree.resolve_styles();
        assert_eq!(stats.paint_marked, 1, "只有复活的消费者重发射");
        let painted = tree.take_paint_work();
        assert!(painted.contains(&revived_text), "{painted:?}");
        assert!(!painted.contains(&skipped));
        assert_eq!(tree.effective_foreground(revived_text), Some(Color::WHITE));
    }

    #[test]
    fn repeated_writes_of_one_node_resolve_once() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = mount(&mut tree, root);
        tree.clear_all_dirty_for_test();

        let first = Color::WHITE.with_opacity(0.5);
        assert!(tree.set_style_patch(container, foreground(Color::WHITE)));
        assert!(tree.set_style_patch(container, foreground(Color::BLACK)));
        assert!(tree.set_style_patch(container, foreground(first)));
        let stats = tree.resolve_styles();
        assert_eq!(stats.resolved_nodes, 1, "同一节点同一轮只记录一次 write");
        assert_eq!(tree.effective_foreground(container), Some(first));
    }

    #[test]
    fn a_reused_slot_starts_a_fresh_write_round() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = mount(&mut tree, root);
        assert!(tree.set_style_patch(first, foreground(Color::WHITE)));
        tree.resolve_styles();
        tree.remove(first).expect("remove");
        let reused = mount(&mut tree, root);
        assert_eq!(reused.index(), first.index(), "前置：arena 槽位必须复用");
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(reused, foreground(Color::BLACK)));
        let stats = tree.resolve_styles();
        assert_eq!(
            stats.resolved_nodes, 1,
            "复用槽位的新节点必须重新记录 write"
        );
        assert_eq!(tree.effective_foreground(reused), Some(Color::BLACK));
    }

    #[test]
    fn ancestor_reenable_does_not_revive_an_explicitly_disabled_subtree() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = mount(&mut tree, root);
        let plain = mount(&mut tree, container);
        let disabled = mount(&mut tree, container);
        let grandchild = mount(&mut tree, disabled);
        let disabled_patch = StylePatch {
            enabled: Some(false),
            pointer_events: Some(false),
            ..StylePatch::default()
        };
        assert!(tree.set_style_patch(disabled, disabled_patch));
        assert!(tree.set_style_patch(
            container,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        for node in [container, plain, disabled, grandchild] {
            assert!(!tree.effective_enabled(node), "祖先 disabled 必须传染");
            assert!(!tree.effective_pointer_events(node));
        }

        assert!(tree.set_style_patch(container, StylePatch::default()));
        tree.resolve_styles();
        assert!(tree.effective_enabled(container));
        assert!(tree.effective_enabled(plain));
        assert!(
            !tree.effective_enabled(disabled),
            "显式 disabled 不得被祖先恢复"
        );
        assert!(!tree.effective_enabled(grandchild));
        assert!(!tree.effective_pointer_events(grandchild));
    }

    #[test]
    fn an_explicitly_enabled_descendant_cannot_revive_a_disabled_ancestor() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let parent = mount(&mut tree, root);
        let child = mount(&mut tree, parent);
        let grandchild = mount(&mut tree, child);
        assert!(tree.set_style_patch(
            parent,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            }
        ));
        assert!(tree.set_style_patch(
            child,
            StylePatch {
                enabled: Some(true),
                pointer_events: Some(true),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        for node in [parent, child, grandchild] {
            assert!(
                !tree.effective_enabled(node),
                "后代显式 enabled 不得复活祖先 disabled"
            );
        }
        assert!(
            tree.effective_pointer_events(child),
            "pointer_events 允许显式恢复"
        );

        assert!(tree.set_style_patch(parent, StylePatch::default()));
        tree.resolve_styles();
        assert!(tree.effective_enabled(parent));
        assert!(
            tree.effective_enabled(child),
            "祖先恢复后显式 enabled 声明照常生效"
        );
        assert!(tree.effective_enabled(grandchild));
    }

    #[test]
    fn visible_cascade_records_explicit_revival_candidates() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let hidden = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .size(px(40.0), px(40.0))
                    .build(),
            )
            .build(&mut tree, root)
            .expect("hidden");
        let revived = NodeBuilder::boxed()
            .build(&mut tree, hidden)
            .expect("revived");
        let text = mount_text(&mut tree, revived, "x");
        assert!(tree.set_style_patch(
            hidden,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        assert!(tree.set_style_patch(
            revived,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        assert!(!tree.effective_visible(hidden));
        assert!(tree.effective_visible(revived), "显式 true 是可复活的声明");
        assert!(tree.effective_visible(text));

        assert!(tree.set_style_patch(hidden, StylePatch::default()));
        tree.resolve_styles();
        assert!(tree.effective_visible(hidden));
        assert!(tree.effective_visible(text));
    }

    #[test]
    fn text_declarations_reach_text_consumers_and_request_reshape() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = mount(&mut tree, root);
        let text = mount_text(&mut tree, container, "x");
        let plain = mount(&mut tree, container);
        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(
            container,
            text_patch(TextStylePatch {
                size: Some(px(20.0)),
                weight: Some(700),
                line_height: Some(1.5),
                ..TextStylePatch::default()
            })
        ));
        let stats = tree.resolve_styles();
        assert_eq!(stats.text_marked, 1);
        assert_eq!(stats.paint_marked, 1, "文本字段变化必须重发射");
        assert!(stats.propagated_nodes >= 2);
        assert!(tree.text_dirty_pending(text), "必须重新整形（TEXT）");
        assert!(!tree.text_dirty_pending(plain));
        let base = TextStylePatch::default();
        let effective = tree.effective_text_style(text, &base);
        assert_eq!(effective.size, Some(px(20.0)));
        assert_eq!(effective.weight, Some(700));
        assert_eq!(effective.line_height, Some(1.5));
    }

    #[test]
    fn same_frame_disable_blocks_hits_and_focus_of_descendants() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container_style = StyleBuilder::new()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .size(px(100.0), px(100.0))
            .build();
        let container = NodeBuilder::boxed()
            .style(container_style)
            .build(&mut tree, root)
            .expect("container");
        let button = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(40.0), px(40.0))
                    .build(),
            )
            .focus(crate::focus::behavior::FocusBehavior::Tab)
            .on_click(crate::event::Action::custom("hit"))
            .build(&mut tree, container)
            .expect("button");
        let _ = tree
            .compute_layout(taffy::geometry::Size {
                width: Some(200.0),
                height: Some(200.0),
            })
            .expect("layout");
        let point = LogicalPoint::new(px(10.0), px(10.0));
        assert_eq!(hit_test(&tree, point).map(|hit| hit.node), Some(button));
        assert!(crate::interaction::focus::structurally_focusable(
            &tree, button
        ));

        assert!(tree.set_style_patch(
            container,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            }
        ));
        assert_eq!(
            tree.get(container)
                .expect("container")
                .style_patch()
                .enabled,
            Some(false)
        );
        assert_eq!(
            tree.get(container)
                .expect("container")
                .style_patch()
                .pointer_events,
            Some(false)
        );
        assert!(!tree.effective_enabled(container));
        assert!(!tree.effective_enabled(button));
        assert!(!tree.effective_pointer_events(button));
        assert_ne!(
            hit_test(&tree, point).map(|hit| hit.node),
            Some(button),
            "同帧 set 之后事件读取必须看到新的 enabled"
        );
        assert!(!crate::interaction::focus::structurally_focusable(
            &tree, button
        ));
    }

    #[test]
    fn cursor_follows_the_nearest_declaration() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = mount(&mut tree, root);
        let inner = mount(&mut tree, outer);
        let text = mount_text(&mut tree, inner, "x");
        assert!(tree.set_style_patch(
            outer,
            StylePatch {
                cursor: Some(Cursor::Pointer),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        assert_eq!(tree.effective_cursor(text), Cursor::Pointer);
        assert!(tree.set_style_patch(
            inner,
            StylePatch {
                cursor: Some(Cursor::Text),
                ..StylePatch::default()
            }
        ));
        tree.resolve_styles();
        assert_eq!(tree.effective_cursor(text), Cursor::Text);
        assert_eq!(tree.effective_cursor(outer), Cursor::Pointer);
    }

    #[test]
    fn popup_subtree_starts_its_inheritance_at_the_popup_root() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let anchor_parent = mount(&mut tree, root);
        let anchor = mount(&mut tree, anchor_parent);
        assert!(tree.set_style_patch(anchor_parent, foreground(Color::WHITE)));
        tree.resolve_styles();
        let popup_root = tree.install_popup_root();
        let popup_text = mount_text(&mut tree, popup_root, "popup");
        assert_eq!(
            tree.effective_foreground(popup_text),
            None,
            "弹层不得继承 anchor 祖先"
        );
        assert_eq!(tree.effective_foreground(anchor), Some(Color::WHITE));

        assert!(tree.set_style_patch(root, foreground(Color::BLACK)));
        tree.resolve_styles();
        assert_eq!(
            tree.effective_foreground(popup_text),
            Some(Color::BLACK),
            "弹层继承链从窗口根开始（popup root 的父链）"
        );
    }

    #[test]
    fn non_inherited_patch_writes_do_not_enter_the_cascade() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = mount(&mut tree, root);
        assert_eq!(tree.style.epoch, INITIAL_STYLE_EPOCH);
        assert!(tree.set_style_patch(
            node,
            StylePatch {
                background: Some(Color::WHITE),
                ..StylePatch::default()
            }
        ));
        assert!(tree.style.writes.is_empty());
        assert_eq!(tree.style.epoch, INITIAL_STYLE_EPOCH);
        let stats = tree.resolve_styles();
        assert_eq!(stats, StyleResolveStats::default());
    }

    #[test]
    fn removed_declarations_fall_back_to_the_initial_value() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = mount(&mut tree, root);
        let text = mount_text(&mut tree, container, "x");
        assert!(tree.set_style_patch(container, foreground(Color::WHITE)));
        tree.resolve_styles();
        assert_eq!(tree.effective_foreground(text), Some(Color::WHITE));
        assert!(tree.set_style_patch(container, StylePatch::default()));
        tree.resolve_styles();
        assert_eq!(tree.effective_foreground(text), None);
        assert_eq!(tree.effective_foreground(container), None);
    }

    fn reference_declared_visible(tree: &NodeTree, node: NodeId) -> Option<bool> {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current) {
                let patch = target.style_patch();
                if !patch.inherit.contains(FieldMask::VISIBLE)
                    && let Some(value) = patch.visible
                {
                    return Some(value);
                }
            }
            cursor = tree.parent(current);
        }
        None
    }

    fn reference_visible(tree: &NodeTree, node: NodeId) -> bool {
        reference_declared_visible(tree, node).unwrap_or(true)
    }

    fn reference_pointer_events(tree: &NodeTree, node: NodeId) -> bool {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current) {
                let patch = target.style_patch();
                if !patch.inherit.contains(FieldMask::POINTER_EVENTS)
                    && let Some(value) = crate::style::computed::pointer_events_declaration(patch)
                {
                    return value;
                }
            }
            cursor = tree.parent(current);
        }
        true
    }

    fn reference_enabled(tree: &NodeTree, node: NodeId) -> bool {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current)
                && crate::style::computed::enabled_declaration(target.style_patch()) == Some(false)
            {
                return false;
            }
            cursor = tree.parent(current);
        }
        true
    }

    fn reference_foreground(tree: &NodeTree, node: NodeId) -> Option<Color> {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current) {
                let patch = target.style_patch();
                if !patch.inherit.contains(FieldMask::FOREGROUND)
                    && let Some(value) = patch.foreground
                {
                    return Some(value);
                }
            }
            cursor = tree.parent(current);
        }
        None
    }

    fn reference_cursor(tree: &NodeTree, node: NodeId) -> Cursor {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current) {
                let patch = target.style_patch();
                if !patch.inherit.contains(FieldMask::CURSOR)
                    && let Some(value) = patch.cursor
                {
                    return value;
                }
            }
            cursor = tree.parent(current);
        }
        Cursor::Default
    }

    fn reference_text_value<T: Copy>(
        tree: &NodeTree,
        node: NodeId,
        field: FieldMask,
        read: impl Fn(&TextStylePatch) -> Option<T>,
    ) -> Option<T> {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Ok(target) = tree.get(current) {
                let patch = target.style_patch();
                if !patch.inherit.contains(field)
                    && let Some(value) = read(&patch.text)
                {
                    return Some(value);
                }
            }
            cursor = tree.parent(current);
        }
        None
    }

    fn reference_subtree_override(
        tree: &NodeTree,
        node: NodeId,
        revives: impl Fn(&StylePatch) -> bool,
    ) -> bool {
        let mut found = false;
        tree.for_each_subtree(node, |candidate| {
            if candidate != node
                && tree
                    .get(candidate)
                    .is_ok_and(|target| revives(target.style_patch()))
            {
                found = true;
            }
        });
        found
    }

    fn reference_revives_visible(patch: &StylePatch) -> bool {
        patch.visible == Some(true) && !patch.inherit.contains(FieldMask::VISIBLE)
    }

    fn reference_revives_pointer_events(patch: &StylePatch) -> bool {
        patch.pointer_events == Some(true) && !patch.inherit.contains(FieldMask::POINTER_EVENTS)
    }

    fn chain_debug(tree: &NodeTree, node: NodeId) -> Vec<String> {
        let mut out = Vec::new();
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            let patch = tree.get(current).map(|target| target.style_patch());
            out.push(format!(
                "{current:?}:size={:?}:visible={:?}:inherit={:?}",
                patch.as_ref().map(|patch| patch.text.size),
                patch.as_ref().map(|patch| patch.visible),
                patch.as_ref().map(|patch| patch.inherit)
            ));
            cursor = tree.parent(current);
        }
        out
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0
        }

        fn below(&mut self, limit: usize) -> usize {
            (self.next() >> 33) as usize % limit.max(1)
        }
    }

    fn random_patch(rng: &mut Rng) -> StylePatch {
        let mut patch = StylePatch::default();
        match rng.below(5) {
            0 => {
                patch.foreground =
                    Some([Color::WHITE, Color::BLACK, Color::TRANSPARENT][rng.below(3)])
            }
            1 => patch.visible = Some(rng.below(2) == 0),
            2 => {
                patch.enabled = Some(rng.below(2) == 0);
                patch.pointer_events = Some(rng.below(2) == 0);
            }
            3 => {
                patch.text.size = Some(px(10.0 + rng.below(6) as f32));
                patch.text.weight = Some(if rng.below(2) == 0 { 400 } else { 700 });
            }
            _ => {
                patch.cursor = Some([Cursor::Default, Cursor::Pointer, Cursor::Text][rng.below(3)])
            }
        }
        if rng.below(6) == 0 {
            patch.inherit =
                [FieldMask::FOREGROUND, FieldMask::VISIBLE, FieldMask::SIZE][rng.below(3)];
        }
        patch
    }

    #[test]
    fn subtree_override_gates_follow_explicit_revival_declarations() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = mount(&mut tree, root);
        let inner = mount(&mut tree, outer);
        assert!(!tree.subtree_visible_override(outer));
        assert!(!tree.subtree_pointer_events_override(outer));

        assert!(tree.set_style_patch(
            inner,
            StylePatch {
                visible: Some(true),
                pointer_events: Some(true),
                ..StylePatch::default()
            }
        ));
        assert!(
            tree.subtree_visible_override(outer) && tree.subtree_visible_override(root),
            "显式 visible=true 必须让全部祖先的子树闸门打开"
        );
        assert!(
            tree.subtree_pointer_events_override(outer)
                && tree.subtree_pointer_events_override(root)
        );
        assert!(
            !tree.subtree_visible_override(inner),
            "闸门只统计严格后代，不统计本节点自己的声明"
        );

        assert!(tree.set_style_patch(
            inner,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        assert!(!tree.subtree_visible_override(outer));
        assert!(!tree.subtree_pointer_events_override(outer));

        assert!(tree.set_style_patch(
            inner,
            StylePatch {
                inherit: FieldMask::VISIBLE,
                ..StylePatch::default()
            }
        ));
        assert!(
            !tree.subtree_visible_override(outer),
            "显式复位到继承值不是复活声明"
        );

        let revived = mount(&mut tree, outer);
        assert!(tree.set_style_patch(
            revived,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            }
        ));
        assert!(tree.subtree_visible_override(outer));
        tree.remove(revived).expect("remove");
        assert!(
            !tree.subtree_visible_override(outer),
            "删除子树必须精确回收闸门计数"
        );
    }

    #[test]
    fn randomized_cascade_matches_full_recompute() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut ids = vec![root];
        let mut rng = Rng(0x5EED_1234_ABCD_0001);
        for round in 0..1000 {
            match rng.below(10) {
                0..=5 => {
                    let node = ids[rng.below(ids.len())];
                    if tree.get(node).is_ok() {
                        let patch = random_patch(&mut rng);
                        assert!(tree.set_style_patch(node, patch));
                    }
                }
                6..=7 => {
                    if ids.len() < 40 {
                        let parent = ids[rng.below(ids.len())];
                        if tree
                            .get(parent)
                            .is_ok_and(|target| !target.kind_tag().is_leaf())
                        {
                            let child = if rng.below(3) == 0 {
                                mount_text(
                                    &mut tree,
                                    parent,
                                    if rng.below(2) == 0 { "ab" } else { "cd" },
                                )
                            } else {
                                mount(&mut tree, parent)
                            };
                            ids.push(child);
                        }
                    }
                }
                8 if ids.len() > 8 => {
                    let index = 1 + rng.below(ids.len() - 1);
                    let node = ids[index];
                    if tree.get(node).is_ok() {
                        tree.remove(node).expect("remove");
                        ids.retain(|candidate| *candidate != node && tree.get(*candidate).is_ok());
                    }
                }
                _ => {}
            }
            tree.resolve_styles();
            for node in ids.iter().copied() {
                if tree.get(node).is_err() {
                    continue;
                }
                materialize(&mut tree, node);
                assert!(is_fresh(&tree, node), "第 {round} 轮：节点必须被物化");
                let computed = computed_at(&tree, node).expect("computed");
                assert_eq!(
                    computed.visible_value(),
                    reference_visible(&tree, node),
                    "第 {round} 轮 visible node={node:?} chain={:?} fresh={}",
                    chain_debug(&tree, node),
                    is_fresh(&tree, node)
                );
                assert_eq!(
                    computed.pointer_events_value(),
                    reference_pointer_events(&tree, node),
                    "第 {round} 轮 pointer_events"
                );
                assert_eq!(
                    computed.enabled_value(),
                    reference_enabled(&tree, node),
                    "第 {round} 轮 enabled"
                );
                assert_eq!(
                    computed.foreground_value(),
                    reference_foreground(&tree, node),
                    "第 {round} 轮 foreground"
                );
                assert_eq!(
                    computed.cursor_value(),
                    reference_cursor(&tree, node),
                    "第 {round} 轮 cursor"
                );
                assert_eq!(
                    tree.subtree_visible_override(node),
                    reference_subtree_override(&tree, node, reference_revives_visible),
                    "第 {round} 轮 subtree_visible_override node={node:?}"
                );
                assert_eq!(
                    tree.subtree_pointer_events_override(node),
                    reference_subtree_override(&tree, node, reference_revives_pointer_events),
                    "第 {round} 轮 subtree_pointer_events_override node={node:?}"
                );
                assert_eq!(
                    computed.text.weight.value(),
                    reference_text_value(&tree, node, FieldMask::WEIGHT, |text| text.weight),
                    "第 {round} 轮 text.weight"
                );
                assert_eq!(
                    computed
                        .text
                        .size
                        .value()
                        .map(|value| value.value().to_bits()),
                    reference_text_value(&tree, node, FieldMask::SIZE, |text| text.size)
                        .map(|value| value.value().to_bits()),
                    "第 {round} 轮 text.size node={node:?} chain={:?} fresh={}",
                    chain_debug(&tree, node),
                    is_fresh(&tree, node)
                );
            }
        }
    }

    #[test]
    fn resolve_computed_matches_a_fresh_walk_without_cached_entries() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = mount(&mut tree, root);
        let inner = mount(&mut tree, outer);
        let text = mount_text(&mut tree, inner, "x");
        assert!(tree.set_style_patch(
            outer,
            StylePatch {
                foreground: Some(Color::WHITE),
                visible: Some(false),
                cursor: Some(Cursor::Pointer),
                ..StylePatch::default()
            }
        ));
        assert!(tree.set_style_patch(
            inner,
            text_patch(TextStylePatch {
                size: Some(px(22.0)),
                ..TextStylePatch::default()
            })
        ));
        let computed = resolve_computed(&tree, text);
        assert_eq!(computed.foreground_value(), Some(Color::WHITE));
        assert!(!computed.visible_value());
        assert_eq!(computed.cursor_value(), Cursor::Pointer);
        assert_eq!(computed.text.size.value(), Some(px(22.0)));
        assert_eq!(effective_foreground(&mut tree, text), Some(Color::WHITE));
        assert!(!effective_visible(&tree, text));
        assert!(effective_pointer_events(&tree, text));
        assert!(effective_enabled(&tree, text));
    }
}
