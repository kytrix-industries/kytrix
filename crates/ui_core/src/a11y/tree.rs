use std::sync::atomic::{AtomicU64, Ordering};

use smallvec::SmallVec;

use crate::{
    a11y::{
        A11yAction, A11yDiagnostic, A11yLabel, A11yLabelSource, A11yNode, A11yNodeId,
        A11yOrientation, A11yOverride, A11yPatch, A11yRole, A11yScroll,
        identity::{A11yIds, A11yKey},
        mapping::{
            a11y_disabled, a11y_read_only, bounds_of, effective_actions, effective_description,
            effective_label, effective_role, effective_value, is_decorative_image, is_hidden,
            is_text_input_role,
        },
        popup::{A11yPopupContext, A11yPopupOverlay, is_physical_descendant, resolve_parent},
        textrun,
    },
    interaction::ScrollAxes,
    math::DevicePixelRatio,
    node::{
        dependency::ReadCtx,
        id::NodeId,
        tree::{NodeKind, NodeTree},
    },
    paint::style::Clip,
};

pub(crate) struct A11yBuildContext<'a> {
    pub popup: &'a A11yPopupContext,
    pub focus: Option<NodeId>,
    pub active_descendant: Option<NodeId>,
    pub patch_parents: &'a PatchParentIndex,
    parents: std::cell::RefCell<ahash::HashMap<NodeId, Option<NodeId>>>,
    depths: std::cell::RefCell<ahash::HashMap<NodeId, usize>>,
}

impl<'a> A11yBuildContext<'a> {
    pub(crate) fn new(
        popup: &'a A11yPopupContext,
        focus: Option<NodeId>,
        active_descendant: Option<NodeId>,
        patch_parents: &'a PatchParentIndex,
    ) -> Self {
        Self {
            popup,
            focus,
            active_descendant,
            patch_parents,
            parents: std::cell::RefCell::new(ahash::HashMap::default()),
            depths: std::cell::RefCell::new(ahash::HashMap::default()),
        }
    }

    fn overlay(&self, node: NodeId) -> Option<&A11yPopupOverlay> {
        self.popup.overlay(node)
    }

    pub(crate) fn parent_of(&self, tree: &NodeTree, node: NodeId) -> Option<NodeId> {
        if let Some(cached) = self.parents.borrow().get(&node) {
            return *cached;
        }
        let parent = effective_a11y_parent(tree, node, patch_child(tree, node), self);
        self.parents.borrow_mut().insert(node, parent);
        parent
    }

    pub(crate) fn depth_of(&self, tree: &NodeTree, node: NodeId) -> usize {
        if let Some(depth) = self.depths.borrow().get(&node) {
            return *depth;
        }
        let mut path: SmallVec<[NodeId; 16]> = SmallVec::new();
        let mut cached = None;
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Some(depth) = self.depths.borrow().get(&current) {
                cached = Some(*depth);
                break;
            }
            path.push(current);
            cursor = self.parent_of(tree, current);
        }
        let mut parent_depth = cached;
        for current in path.iter().rev() {
            let depth = parent_depth.map_or(0, |parent| parent + 1);
            self.depths.borrow_mut().insert(*current, depth);
            parent_depth = Some(depth);
        }
        self.depths.borrow().get(&node).copied().unwrap_or_default()
    }
}

pub(crate) type PatchParentIndex = ahash::HashMap<NodeId, SmallVec<[NodeId; 2]>>;

#[derive(Default)]
pub(crate) struct PatchParents {
    children: PatchParentIndex,
    parent_of: ahash::HashMap<NodeId, NodeId>,
    pending: ahash::HashSet<NodeId>,
}

impl PatchParents {
    pub(crate) fn rebuild(tree: &NodeTree) -> Self {
        let mut parents = Self::default();
        tree.for_each_dfs(|node| match declared_patch_parent(tree, node) {
            Some(parent) => parents.insert(tree, node, parent),
            None if declares_patch_parent(tree, node) => {
                parents.pending.insert(node);
            }
            None => {}
        });
        parents
    }

    pub(crate) fn index(&self) -> &PatchParentIndex {
        &self.children
    }

    pub(crate) fn reconcile(&mut self, tree: &mut NodeTree, dirty: &[NodeId]) -> bool {
        let mut changed = false;
        let existing: SmallVec<[(NodeId, NodeId); 8]> = self
            .parent_of
            .iter()
            .map(|(child, parent)| (*child, *parent))
            .collect();
        for (child, old_parent) in existing {
            match declared_patch_parent(tree, child) {
                Some(new_parent) if new_parent == old_parent => {}
                new_parent => {
                    self.remove(child);
                    changed |= tree.mark_a11y(old_parent);
                    changed |= tree.mark_a11y(child);
                    if let Some(new_parent) = new_parent {
                        self.insert(tree, child, new_parent);
                        changed |= tree.mark_a11y(new_parent);
                    } else if declares_patch_parent(tree, child) {
                        self.pending.insert(child);
                    }
                }
            }
        }
        for child in dirty {
            if self.parent_of.contains_key(child) {
                continue;
            }
            if tree.get(*child).is_err() || !declares_patch_parent(tree, *child) {
                self.pending.remove(child);
                continue;
            }
            let Some(parent) = declared_patch_parent(tree, *child) else {
                self.pending.insert(*child);
                continue;
            };
            self.pending.remove(child);
            self.insert(tree, *child, parent);
            changed |= tree.mark_a11y(parent);
            changed |= tree.mark_a11y(*child);
        }
        let retry: SmallVec<[NodeId; 8]> = self.pending.iter().copied().collect();
        for child in retry {
            if tree.get(child).is_err() || !declares_patch_parent(tree, child) {
                self.pending.remove(&child);
                continue;
            }
            let Some(parent) = declared_patch_parent(tree, child) else {
                continue;
            };
            self.pending.remove(&child);
            self.insert(tree, child, parent);
            changed |= tree.mark_a11y(parent);
            changed |= tree.mark_a11y(child);
        }
        changed
    }

    pub(crate) fn resort(&mut self, tree: &NodeTree) {
        for children in self.children.values_mut() {
            children.sort_by(|left, right| physical_order(tree, *left, *right));
        }
    }

    pub(crate) fn parents(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.children.keys().copied()
    }

    fn insert(&mut self, tree: &NodeTree, child: NodeId, parent: NodeId) {
        self.pending.remove(&child);
        self.parent_of.insert(child, parent);
        let children = self.children.entry(parent).or_default();
        if !children.contains(&child) {
            children.push(child);
            children.sort_by(|left, right| physical_order(tree, *left, *right));
        }
    }

    fn remove(&mut self, child: NodeId) -> Option<NodeId> {
        self.pending.remove(&child);
        let parent = self.parent_of.remove(&child)?;
        if let Some(children) = self.children.get_mut(&parent) {
            children.retain(|candidate| *candidate != child);
            if children.is_empty() {
                self.children.remove(&parent);
            }
        }
        Some(parent)
    }
}

fn declares_patch_parent(tree: &NodeTree, node: NodeId) -> bool {
    patch_child(tree, node).is_some_and(|patch| patch.a11y_parent.is_some())
}

fn physical_order(tree: &NodeTree, left: NodeId, right: NodeId) -> std::cmp::Ordering {
    if left == right {
        return std::cmp::Ordering::Equal;
    }
    let left_chain = root_chain(tree, left);
    let right_chain = root_chain(tree, right);
    let shared = left_chain
        .iter()
        .zip(right_chain.iter())
        .take_while(|(a, b)| a == b)
        .count();
    if shared == left_chain.len().min(right_chain.len()) {
        return left_chain.len().cmp(&right_chain.len());
    }
    let parent = left_chain[shared - 1];
    let left_position = tree
        .children_ids(parent)
        .position(|child| child == left_chain[shared]);
    let right_position = tree
        .children_ids(parent)
        .position(|child| child == right_chain[shared]);
    left_position.cmp(&right_position)
}

fn root_chain(tree: &NodeTree, node: NodeId) -> SmallVec<[NodeId; 16]> {
    let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        chain.push(current);
        cursor = tree.parent(current);
    }
    chain.reverse();
    chain
}

fn declared_patch_parent(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let requested = patch_child(tree, node).and_then(|patch| patch.a11y_parent)?;
    let parent = resolve_parent(tree, node, requested)?;
    (!patch_parent_cycle(tree, node, parent)).then_some(parent)
}

fn patch_parent_cycle(tree: &NodeTree, node: NodeId, parent: NodeId) -> bool {
    let mut cursor = Some(parent);
    let mut steps = 0usize;
    while let Some(current) = cursor {
        if current == node {
            return true;
        }
        steps += 1;
        if steps > tree.len() {
            return true;
        }
        cursor = patch_child(tree, current).and_then(|patch| patch.a11y_parent);
    }
    false
}

pub(crate) struct A11yRecord {
    pub node: A11yNode,
    pub text_run: Option<A11yNode>,
}

pub(crate) struct NodeA11y {
    pub over: Option<A11yOverride>,
    pub bind: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> A11yPatch>>,
    pub patch: A11yPatch,
}

impl NodeA11y {
    pub(crate) fn new(
        over: Option<A11yOverride>,
        bind: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> A11yPatch>>,
    ) -> Self {
        Self {
            over,
            bind,
            patch: A11yPatch::default(),
        }
    }
}

impl std::fmt::Debug for NodeA11y {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeA11y")
            .field("over", &self.over)
            .field("bind", &self.bind.as_ref().map(|_| "<closure>"))
            .field("patch", &self.patch)
            .finish()
    }
}

#[cfg(test)]
pub(crate) fn node_a11y(
    tree: &NodeTree,
    node: NodeId,
    scale: DevicePixelRatio,
    title: &str,
    ids: &mut A11yIds,
    diagnostics: &mut Vec<A11yDiagnostic>,
) -> Option<A11yNode> {
    let mut tables = CollectionSemanticsCache::default();
    let context = A11yPopupContext::default();
    node_a11y_records_with_cache(
        tree,
        node,
        scale,
        title,
        ids,
        &mut tables,
        &A11yBuildContext::new(&context, None, None, &PatchParentIndex::default()),
        diagnostics,
    )
    .map(|record| record.node)
}

#[cfg(test)]
pub(crate) fn node_a11y_with_cache(
    tree: &NodeTree,
    node: NodeId,
    scale: DevicePixelRatio,
    title: &str,
    ids: &mut A11yIds,
    tables: &mut CollectionSemanticsCache,
    diagnostics: &mut Vec<A11yDiagnostic>,
) -> Option<A11yNode> {
    let context = A11yPopupContext::default();
    node_a11y_records_with_cache(
        tree,
        node,
        scale,
        title,
        ids,
        tables,
        &A11yBuildContext::new(&context, None, None, &PatchParentIndex::default()),
        diagnostics,
    )
    .map(|record| record.node)
}

pub(crate) fn node_a11y_records_with_cache(
    tree: &NodeTree,
    node: NodeId,
    scale: DevicePixelRatio,
    title: &str,
    ids: &mut A11yIds,
    tables: &mut CollectionSemanticsCache,
    context: &A11yBuildContext<'_>,
    diagnostics: &mut Vec<A11yDiagnostic>,
) -> Option<A11yRecord> {
    let target = tree.get(node).ok()?;
    if tree.hit_focus_skip(node) == crate::node::tree::HitFocusSkip::Container {
        return None;
    }
    let slot = tree.a11y_of(node);
    let over = slot.and_then(|slot| slot.over.as_ref());
    let patch = slot.map(|slot| &slot.patch);
    let overlay = context.overlay(node);

    let role = overlay
        .and_then(|overlay| overlay.role)
        .unwrap_or_else(|| effective_role(tree, node, target, over, patch));
    let lifted_window = if matches!(
        role,
        A11yRole::Table | A11yRole::Grid | A11yRole::Tree | A11yRole::ListBox | A11yRole::Menu
    ) {
        lifted_scroll_window(tree, node)
    } else {
        None
    };
    let parent = a11y_parent_for(tree, node, patch, context, diagnostics);
    let mut label = effective_label(tree, node, target, role, over, patch);
    if label.is_none() {
        label = overlay
            .and_then(|overlay| overlay.label.clone())
            .map(|text| A11yLabel::new(text, A11yLabelSource::Override));
    }
    if node == tree.root() && label.is_none() && !title.is_empty() {
        label = Some(A11yLabel::new(
            smol_str::SmolStr::new(title),
            A11yLabelSource::Override,
        ));
    }
    let value = effective_value(target, role, over, patch);
    let description = effective_description(over, patch);
    let checked = patch.and_then(|patch| patch.checked);
    let hidden = is_hidden(tree, node, target, role, label.as_ref(), over, patch)
        || overlay.is_some_and(|overlay| overlay.hidden)
        || hidden_by_skipped_ancestors(tree, node, parent)
        || hidden_outside_modal_scope(tree, node, context.popup)
        || hidden_menu_separator(tree, node, role, context);
    let disabled = a11y_disabled(tree, node);
    let read_only = a11y_read_only(tree, node);
    let mut actions = effective_actions(tree, node, role, over, patch, disabled, read_only);
    if let Some(overlay) = overlay {
        for action in &overlay.actions {
            if !actions.contains(action) {
                actions.push(*action);
            }
        }
    }

    let decorative_image = is_decorative_image(target, over);
    if role == A11yRole::Image
        && label.is_none()
        && let Some(kind) = match target.kind() {
            NodeKind::Canvas(_) => Some(crate::a11y::A11yDrawKind::Canvas),
            NodeKind::Geometry(_) => Some(crate::a11y::A11yDrawKind::Geometry),
            NodeKind::Image(_) if !decorative_image => Some(crate::a11y::A11yDrawKind::Image),
            _ => None,
        }
    {
        diagnostics.push(A11yDiagnostic::MissingAltText { node, kind });
    }
    if label.is_none()
        && (is_text_input_role(role)
            || (value.is_none()
                && matches!(
                    role,
                    A11yRole::Button
                        | A11yRole::CheckBox
                        | A11yRole::Switch
                        | A11yRole::RadioButton
                        | A11yRole::Slider
                        | A11yRole::MenuItem
                        | A11yRole::MenuItemCheckBox
                        | A11yRole::MenuItemRadio
                        | A11yRole::ListBoxOption
                        | A11yRole::ScrollBar
                        | A11yRole::Menu
                        | A11yRole::MenuBar
                        | A11yRole::ComboBox
                        | A11yRole::ListBox
                        | A11yRole::ColorWell
                        | A11yRole::Tooltip
                )))
    {
        diagnostics.push(A11yDiagnostic::MissingLabel { node });
    }

    let mut custom_actions = match patch.and_then(|patch| patch.custom_actions.clone()) {
        Some(actions) => actions,
        None => over
            .map(|over| over.custom_actions.clone())
            .unwrap_or_default(),
    };
    custom_actions.retain(|custom| {
        if custom.id == crate::a11y::DISMISS_CUSTOM_ACTION_ID {
            diagnostics.push(A11yDiagnostic::ReservedCustomAction {
                node,
                id: custom.id,
            });
            false
        } else {
            true
        }
    });
    for action in &actions {
        if let crate::a11y::A11yAction::Custom(id) = action
            && !custom_actions.iter().any(|custom| custom.id == *id)
        {
            diagnostics.push(A11yDiagnostic::UnregisteredCustomAction { node, id: *id });
        }
    }

    let editable = is_text_input_role(role) && tree.editable(node).is_some();
    let text_metrics = match role {
        A11yRole::Label | A11yRole::TextRun => value.as_deref().and_then(textrun::text_metrics),
        _ => None,
    };
    let (character_lengths, word_starts) = text_metrics.unwrap_or_default();
    let (editable_lengths, editable_word_starts) = if editable {
        value
            .as_deref()
            .and_then(textrun::text_metrics)
            .unwrap_or_default()
    } else {
        (Vec::new(), Vec::new())
    };
    let (character_positions, character_widths) = match (role, value.as_deref()) {
        (A11yRole::TextRun, Some(value)) => {
            textrun::character_metrics(tree, node, value, &character_lengths, scale)
                .unwrap_or_default()
        }
        _ => (Vec::new(), Vec::new()),
    };
    let text_selection = match role {
        A11yRole::TextRun => patch
            .and_then(|patch| patch.selection)
            .or_else(|| over.and_then(|over| over.selection))
            .map(|selection| textrun::selection(&character_lengths, selection)),
        _ if editable => patch
            .and_then(|patch| patch.selection)
            .or_else(|| over.and_then(|over| over.selection))
            .map(|selection| textrun::selection(&editable_lengths, selection)),
        _ => None,
    };

    let table = derive_table_semantics(tree, node, role, over, patch, tables);
    let sort = patch
        .and_then(|patch| patch.sort)
        .or_else(|| over.and_then(|over| over.sort));

    let scroll = scroll_state(tree, node)
        .or_else(|| lifted_window.and_then(|window| scroll_state(tree, window)));
    let clips_children = clips_children_of(tree, node) || lifted_window.is_some();

    let modal = patch
        .and_then(|patch| patch.modal)
        .or_else(|| over.map(|over| over.modal))
        .unwrap_or(false)
        || overlay.is_some_and(|overlay| overlay.modal);
    let expanded = overlay
        .and_then(|overlay| overlay.expanded)
        .or_else(|| patch.and_then(|patch| patch.expanded));
    let has_popup = overlay
        .and_then(|overlay| overlay.has_popup)
        .or_else(|| patch.and_then(|patch| patch.has_popup));
    let declared_owns = patch
        .and_then(|patch| patch.owns.clone())
        .unwrap_or_else(|| {
            overlay
                .map(|overlay| overlay.owns.clone())
                .unwrap_or_default()
        });
    let declared_controls = match overlay.map(|overlay| overlay.controls.clone()) {
        Some(controls) if !controls.is_empty() => controls,
        _ => patch
            .and_then(|patch| patch.controls.clone())
            .unwrap_or_default(),
    };
    let declared_described_by = patch
        .and_then(|patch| patch.described_by)
        .or_else(|| overlay.and_then(|overlay| overlay.described_by));
    let focused = patch
        .and_then(|patch| patch.focused)
        .unwrap_or(context.focus == Some(node));
    let record_active = focused.then_some(context.active_descendant).flatten();
    let declared_active =
        record_active.or_else(|| overlay.and_then(|overlay| overlay.active_descendant));
    let busy = patch
        .and_then(|patch| patch.busy)
        .or_else(|| over.map(|over| over.busy))
        .unwrap_or(false);
    let invalid = patch
        .and_then(|patch| patch.invalid)
        .or_else(|| over.map(|over| over.invalid))
        .unwrap_or(false);
    let error_message = patch
        .and_then(|patch| patch.error_message)
        .or_else(|| over.and_then(|over| over.error_message))
        .filter(|target| tree.get(*target).is_ok())
        .map(|target| {
            let key = identity_key(
                tree,
                target,
                over_child(tree, target),
                patch_child(tree, target),
            );
            ids.id_for(tree, target, key, diagnostics)
        });
    let placeholder = patch
        .and_then(|patch| patch.placeholder.clone())
        .or_else(|| over.and_then(|over| over.placeholder.clone()));
    let level = patch
        .and_then(|patch| patch.level)
        .or_else(|| over.and_then(|over| over.level));
    let orientation = patch
        .and_then(|patch| patch.orientation)
        .or_else(|| over.and_then(|over| over.orientation));

    let id = ids.id_for(
        tree,
        node,
        identity_key(tree, node, over, patch),
        diagnostics,
    );
    let mut children: Vec<A11yNodeId> = a11y_children(tree, node, role, tables, context)
        .into_iter()
        .map(|child| {
            let key = identity_key(
                tree,
                child,
                over_child(tree, child),
                patch_child(tree, child),
            );
            ids.id_for(tree, child, key, diagnostics)
        })
        .collect();
    let owns = related_ids(
        tree,
        node,
        &declared_owns,
        RelatedFilter::Owned,
        context,
        ids,
        diagnostics,
    );
    let controls = related_ids(
        tree,
        node,
        &declared_controls,
        RelatedFilter::Owned,
        context,
        ids,
        diagnostics,
    );
    let described_by = declared_described_by.map_or_else(SmallVec::new, |target| {
        related_ids(
            tree,
            node,
            std::slice::from_ref(&target),
            RelatedFilter::Referenced,
            context,
            ids,
            diagnostics,
        )
    });
    let active_descendant = declared_active.and_then(|target| {
        related_ids(
            tree,
            node,
            std::slice::from_ref(&target),
            RelatedFilter::Referenced,
            context,
            ids,
            diagnostics,
        )
        .first()
        .copied()
    });
    let text_run = editable.then(|| {
        let owner_key = identity_key(tree, node, over, patch).map(|key| A11yKey::VirtualTextRun {
            owner: Box::new(key),
        });
        let run_id = ids.id_for_text_run(node, owner_key);
        let run = text_run_record(
            tree,
            node,
            id,
            run_id,
            TextRunText {
                value: value.clone().unwrap_or_default(),
                character_lengths: editable_lengths,
                word_starts: editable_word_starts,
            },
            scale,
            disabled,
        );
        (run_id, run)
    });
    let (text_run_id, text_run) = match text_run {
        Some((run_id, run)) => (Some(run_id), Some(run)),
        None => (None, None),
    };
    if let Some(run_id) = text_run_id {
        children.insert(0, run_id);
    }
    let parent = parent.map(|parent| {
        let key = identity_key(
            tree,
            parent,
            over_child(tree, parent),
            patch_child(tree, parent),
        );
        ids.id_for(tree, parent, key, diagnostics)
    });
    let node = A11yNode {
        id,
        engine: node,
        role,
        label,
        value,
        description,
        bounds: bounds_of(tree, node, scale),
        actions,
        hidden,
        disabled,
        checked,
        selected: patch.and_then(|patch| patch.selected),
        expanded,
        has_popup,
        controls,
        owns,
        described_by,
        active_descendant,
        live: patch
            .and_then(|patch| patch.live)
            .or_else(|| over.and_then(|over| over.live)),
        pos_in_set: patch
            .and_then(|patch| patch.pos_in_set)
            .or_else(|| over.and_then(|over| over.pos_in_set))
            .or_else(|| virtual_set_position(tree, node).map(|(index, _)| index)),
        size_of_set: size_of_set_of(tree, node)
            .or_else(|| lifted_window.and_then(|window| size_of_set_of(tree, window))),
        numeric_value: patch
            .and_then(|patch| patch.numeric_value)
            .or_else(|| over.and_then(|over| over.numeric_value)),
        min_numeric_value: patch
            .and_then(|patch| patch.min_numeric_value)
            .or_else(|| over.and_then(|over| over.min_numeric_value)),
        max_numeric_value: patch
            .and_then(|patch| patch.max_numeric_value)
            .or_else(|| over.and_then(|over| over.max_numeric_value)),
        numeric_value_step: patch
            .and_then(|patch| patch.numeric_value_step)
            .or_else(|| over.and_then(|over| over.numeric_value_step)),
        numeric_value_jump: patch
            .and_then(|patch| patch.numeric_value_jump)
            .or_else(|| over.and_then(|over| over.numeric_value_jump)),
        row_index: table.row_index,
        column_index: table.column_index,
        row_count: table.row_count,
        column_count: table.column_count,
        sort,
        scroll,
        clips_children,
        custom_actions,
        character_lengths,
        word_starts,
        character_positions,
        character_widths,
        text_selection,
        text_run: text_run_id,
        read_only,
        modal,
        busy,
        invalid,
        error_message,
        placeholder,
        level,
        orientation,
        children,
        parent,
    };
    Some(A11yRecord { node, text_run })
}

fn over_child(tree: &NodeTree, node: NodeId) -> Option<&A11yOverride> {
    tree.a11y_of(node).and_then(|slot| slot.over.as_ref())
}

fn patch_child(tree: &NodeTree, node: NodeId) -> Option<&A11yPatch> {
    tree.a11y_of(node).map(|slot| &slot.patch)
}

struct TextRunText {
    value: smol_str::SmolStr,
    character_lengths: Vec<u8>,
    word_starts: Vec<u8>,
}

fn text_run_record(
    tree: &NodeTree,
    engine: NodeId,
    input: A11yNodeId,
    id: A11yNodeId,
    text: TextRunText,
    scale: DevicePixelRatio,
    disabled: bool,
) -> A11yNode {
    let (character_positions, character_widths) =
        textrun::character_metrics(tree, engine, &text.value, &text.character_lengths, scale)
            .unwrap_or_default();
    A11yNode {
        id,
        engine,
        role: A11yRole::TextRun,
        label: None,
        value: Some(text.value),
        description: None,
        bounds: bounds_of(tree, engine, scale),
        actions: if disabled {
            Vec::new()
        } else {
            vec![A11yAction::SetTextSelection]
        },
        hidden: false,
        disabled: false,
        checked: None,
        selected: None,
        expanded: None,
        has_popup: None,
        controls: SmallVec::new(),
        owns: SmallVec::new(),
        described_by: SmallVec::new(),
        active_descendant: None,
        row_index: None,
        column_index: None,
        row_count: None,
        column_count: None,
        live: None,
        pos_in_set: None,
        size_of_set: None,
        numeric_value: None,
        min_numeric_value: None,
        max_numeric_value: None,
        numeric_value_step: None,
        numeric_value_jump: None,
        sort: None,
        scroll: None,
        clips_children: false,
        custom_actions: Vec::new(),
        character_lengths: text.character_lengths,
        word_starts: text.word_starts,
        character_positions,
        character_widths,
        text_selection: None,
        text_run: None,
        read_only: false,
        modal: false,
        busy: false,
        invalid: false,
        error_message: None,
        placeholder: None,
        level: None,
        orientation: None,
        children: Vec::new(),
        parent: Some(input),
    }
}

fn identity_key(
    tree: &NodeTree,
    node: NodeId,
    over: Option<&A11yOverride>,
    patch: Option<&A11yPatch>,
) -> Option<A11yKey> {
    if let Some(key) = patch
        .and_then(|patch| patch.key)
        .or_else(|| over.and_then(|over| over.key))
    {
        return Some(A11yKey::App(key));
    }
    let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cursor = node;
    let row = loop {
        let parent = tree.parent(cursor)?;
        if tree.virtual_slot(parent).is_some() {
            break (parent, cursor);
        }
        chain.push(cursor);
        cursor = parent;
    };
    let (list, row) = row;
    let key = virtual_row_key(tree, list, row)?;
    if chain.is_empty() {
        return Some(A11yKey::VirtualRow { list, key });
    }
    let mut path: SmallVec<[u16; 4]> = SmallVec::with_capacity(chain.len());
    for index in (0..chain.len()).rev() {
        let child = chain[index];
        let parent = chain.get(index + 1).copied().unwrap_or(row);
        let position = tree
            .children_ids(parent)
            .position(|candidate| candidate == child)?;
        path.push(u16::try_from(position).ok()?);
    }
    Some(A11yKey::VirtualRowDescendant { list, key, path })
}

fn virtual_row_key(tree: &NodeTree, list: NodeId, row: NodeId) -> Option<u64> {
    let slot = tree.virtual_slot(list)?;
    let (index, _) = slot.mounted.iter().find(|(_, mounted)| *mounted == row)?;
    tree.virtual_keys(list)
        .and_then(|keys| keys.get(*index).copied())
        .or_else(|| u64::try_from(*index).ok())
}

pub(crate) fn live_fingerprint(tree: &NodeTree, node: NodeId) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let patch = tree.a11y_of(node).map(|slot| &slot.patch);
    patch
        .and_then(|patch| patch.value.as_deref())
        .hash(&mut hasher);
    patch
        .and_then(|patch| patch.selection)
        .map(|selection| (selection.anchor, selection.focus))
        .hash(&mut hasher);
    patch.and_then(|patch| patch.focused).hash(&mut hasher);
    patch.and_then(|patch| patch.checked).hash(&mut hasher);
    patch.and_then(|patch| patch.selected).hash(&mut hasher);
    hasher.finish()
}

fn virtual_set_position(tree: &NodeTree, node: NodeId) -> Option<(usize, usize)> {
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if let Some(slot) = tree.virtual_slot(current)
            && let Some((index, _)) = slot.mounted.iter().find(|(_, row)| *row == node)
        {
            return Some((*index, slot.count));
        }
        cursor = tree.parent(current);
    }
    None
}

fn size_of_set_of(tree: &NodeTree, node: NodeId) -> Option<usize> {
    let slot = tree.a11y_of(node);
    slot.and_then(|slot| slot.patch.size_of_set)
        .or_else(|| {
            slot.and_then(|slot| slot.over.as_ref())
                .and_then(|over| over.size_of_set)
        })
        .or_else(|| tree.virtual_slot(node).map(|slot| slot.count))
}

fn clips_children_of(tree: &NodeTree, node: NodeId) -> bool {
    tree.scroll_slot(node).is_some()
        || tree
            .get(node)
            .is_ok_and(|state| state.style().clip != Clip::None)
}

fn scroll_state(tree: &NodeTree, node: NodeId) -> Option<A11yScroll> {
    let slot = tree.scroll_slot(node)?;
    let viewport = crate::interaction::scroll::viewport(tree, node);
    let max = crate::interaction::scroll::max_offset(&slot, viewport.size);
    Some(A11yScroll {
        x: slot.offset.x,
        y: slot.offset.y,
        x_max: max.x,
        y_max: max.y,
        orientation: match slot.axes {
            ScrollAxes::Vertical => Some(A11yOrientation::Vertical),
            ScrollAxes::Horizontal => Some(A11yOrientation::Horizontal),
            ScrollAxes::Both => None,
        },
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TableSemantics {
    row_index: Option<usize>,
    column_index: Option<usize>,
    row_count: Option<usize>,
    column_count: Option<usize>,
}

static COLLECTION_SEMANTICS_EPOCH: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct CollectionSemanticsCache {
    tables: ahash::HashMap<NodeId, TableIndex>,
    trees: ahash::HashMap<NodeId, TreeIndex>,
    structure_epoch: u32,
    order_epoch: u32,
    semantics_epoch: u64,
}

#[derive(Default)]
struct TableIndex {
    row_count: Option<usize>,
    column_count: Option<usize>,
    children: Vec<NodeId>,
    rows: Vec<RowEntry>,
    row_of: ahash::HashMap<NodeId, usize>,
}

struct RowEntry {
    index: usize,
    children: Vec<NodeId>,
    column_of: ahash::HashMap<NodeId, usize>,
}

#[derive(Default)]
struct TreeIndex {
    children: ahash::HashMap<NodeId, Vec<NodeId>>,
}

impl CollectionSemanticsCache {
    pub(crate) fn clear(&mut self) {
        self.tables.clear();
        self.trees.clear();
    }

    fn refresh(&mut self, tree: &NodeTree) {
        let structure_epoch = tree.structure_epoch();
        let order_epoch = tree.order_epoch();
        let semantics_epoch = COLLECTION_SEMANTICS_EPOCH.load(Ordering::Relaxed);
        if structure_epoch != self.structure_epoch
            || order_epoch != self.order_epoch
            || semantics_epoch != self.semantics_epoch
        {
            self.tables.clear();
            self.trees.clear();
            self.structure_epoch = structure_epoch;
            self.order_epoch = order_epoch;
            self.semantics_epoch = semantics_epoch;
        }
    }

    fn table(&mut self, tree: &NodeTree, table: NodeId) -> &TableIndex {
        self.refresh(tree);
        self.tables
            .entry(table)
            .or_insert_with(|| build_table_index(tree, table))
    }

    fn tree(&mut self, tree: &NodeTree, root: NodeId) -> &TreeIndex {
        self.refresh(tree);
        self.trees
            .entry(root)
            .or_insert_with(|| build_tree_index(tree, root))
    }
}

fn build_table_index(tree: &NodeTree, table: NodeId) -> TableIndex {
    let mut index = TableIndex::default();
    let mut next_row = 0usize;
    let mut stack: Vec<NodeId> = tree.children_ids(table).rev().collect();
    while let Some(node) = stack.pop() {
        if let Some(slot) = tree.virtual_slot(node) {
            let row_window = slot
                .mounted
                .iter()
                .all(|(_, row)| declared_role(tree, *row) == Some(A11yRole::Row));
            if row_window {
                let base = next_row;
                next_row = next_row.saturating_add(slot.count);
                if tree.parent(node) == Some(table) {
                    index.children.push(node);
                }
                for (item, row) in &slot.mounted {
                    let entry = build_row_entry(tree, *row, base.saturating_add(*item));
                    index.row_of.insert(*row, index.rows.len());
                    index.rows.push(entry);
                    index.children.push(*row);
                }
                continue;
            }
        }
        match declared_role(tree, node) {
            Some(A11yRole::Table | A11yRole::Grid) => {
                if tree.parent(node) == Some(table) {
                    index.children.push(node);
                }
                continue;
            }
            Some(A11yRole::Row) => {
                let entry = build_row_entry(tree, node, next_row);
                next_row = next_row.saturating_add(1);
                index.row_of.insert(node, index.rows.len());
                index.rows.push(entry);
                index.children.push(node);
                continue;
            }
            _ => {}
        }
        if logical_a11y_parent(tree, node) == Some(table) {
            index.children.push(node);
        }
        stack.extend(tree.children_ids(node).rev());
    }
    index.row_count = (next_row > 0).then_some(next_row);
    index.column_count = index
        .rows
        .iter()
        .map(|row| row.column_of.len())
        .max()
        .filter(|count| *count > 0);
    index
}

fn build_row_entry(tree: &NodeTree, row: NodeId, index: usize) -> RowEntry {
    let mut entry = RowEntry {
        index,
        children: Vec::new(),
        column_of: ahash::HashMap::default(),
    };
    let mut stack: Vec<NodeId> = tree.children_ids(row).rev().collect();
    while let Some(node) = stack.pop() {
        match declared_role(tree, node) {
            Some(A11yRole::Cell | A11yRole::ColumnHeader | A11yRole::RowHeader) => {
                let column = entry.column_of.len();
                entry.column_of.insert(node, column);
                entry.children.push(node);
                continue;
            }
            Some(A11yRole::Row | A11yRole::Table | A11yRole::Grid | A11yRole::Tree) => continue,
            _ => {}
        }
        if logical_a11y_parent(tree, node) == Some(row) {
            entry.children.push(node);
        }
        stack.extend(tree.children_ids(node).rev());
    }
    entry
}

fn build_tree_index(tree: &NodeTree, root: NodeId) -> TreeIndex {
    let mut index = TreeIndex::default();
    let mut stack: Vec<(NodeId, NodeId)> = tree
        .children_ids(root)
        .rev()
        .map(|child| (child, root))
        .collect();
    while let Some((node, logical_parent)) = stack.pop() {
        let next_parent = match declared_role(tree, node) {
            Some(A11yRole::TreeItem) => {
                index.children.entry(logical_parent).or_default().push(node);
                node
            }
            Some(A11yRole::Tree) => {
                if tree.parent(node) == Some(logical_parent) {
                    index.children.entry(logical_parent).or_default().push(node);
                }
                continue;
            }
            _ => {
                if tree.parent(node) == Some(logical_parent) {
                    index.children.entry(logical_parent).or_default().push(node);
                }
                logical_parent
            }
        };
        for child in tree.children_ids(node).rev() {
            stack.push((child, next_parent));
        }
    }
    index
}

fn declared_role(tree: &NodeTree, node: NodeId) -> Option<A11yRole> {
    let slot = tree.a11y_of(node)?;
    slot.patch
        .role
        .or_else(|| slot.over.as_ref().and_then(|over| over.role))
}

fn nearest_ancestor_where(
    tree: &NodeTree,
    node: NodeId,
    predicate: impl Fn(A11yRole) -> bool,
) -> Option<NodeId> {
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if declared_role(tree, current).is_some_and(&predicate) {
            return Some(current);
        }
        cursor = tree.parent(current);
    }
    None
}

pub(crate) fn nearest_collection_ancestor(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    nearest_ancestor_where(tree, node, |role| {
        matches!(role, A11yRole::Table | A11yRole::Grid | A11yRole::Tree)
    })
}

fn nearest_declared_container(tree: &NodeTree, node: NodeId) -> Option<(NodeId, A11yRole)> {
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if let Some(
            role @ (A11yRole::Table
            | A11yRole::Grid
            | A11yRole::Tree
            | A11yRole::ListBox
            | A11yRole::Menu),
        ) = declared_role(tree, current)
        {
            return Some((current, role));
        }
        cursor = tree.parent(current);
    }
    None
}

pub(crate) fn is_suppressed_list_window(tree: &NodeTree, node: NodeId) -> bool {
    if tree.virtual_slot(node).is_none() {
        return false;
    }
    let Some((_, owner_role)) = nearest_declared_container(tree, node) else {
        return false;
    };
    let items_all_declare = |expected: A11yRole| {
        tree.virtual_slot(node).is_some_and(|slot| {
            slot.mounted
                .iter()
                .all(|(_, row)| declared_role(tree, *row) == Some(expected))
        })
    };
    match owner_role {
        A11yRole::ListBox | A11yRole::Menu => true,
        A11yRole::Table | A11yRole::Grid => items_all_declare(A11yRole::Row),
        A11yRole::Tree => items_all_declare(A11yRole::TreeItem),
        _ => false,
    }
}

pub(crate) fn lifted_scroll_root(tree: &NodeTree, window: NodeId) -> Option<NodeId> {
    if tree.virtual_slot(window).is_none()
        || tree.scroll_slot(window).is_none()
        || declared_role(tree, window).is_some()
        || !is_suppressed_list_window(tree, window)
    {
        return None;
    }
    let (root, _) = nearest_declared_container(tree, window)?;
    (tree.scroll_slot(root).is_none()).then_some(root)
}

pub(crate) fn lifted_scroll_window(tree: &NodeTree, root: NodeId) -> Option<NodeId> {
    if tree.scroll_slot(root).is_some()
        || !matches!(
            declared_role(tree, root),
            Some(
                A11yRole::Table
                    | A11yRole::Grid
                    | A11yRole::Tree
                    | A11yRole::ListBox
                    | A11yRole::Menu
            )
        )
    {
        return None;
    }
    tree.virtual_containers()
        .iter()
        .copied()
        .find(|window| lifted_scroll_root(tree, *window) == Some(root))
}

pub(crate) fn a11y_scroll_target(
    tree: &NodeTree,
    node: NodeId,
    axis: Option<ScrollAxes>,
) -> Option<NodeId> {
    if let Some(window) = lifted_scroll_window(tree, node)
        && tree
            .scroll_slot(window)
            .is_some_and(|slot| axis.is_none_or(|axis| slot.axes.supports(axis)))
    {
        return Some(window);
    }
    if let Some(slot) = tree.scroll_slot(node)
        && axis.is_none_or(|axis| slot.axes.supports(axis))
    {
        return Some(node);
    }
    crate::interaction::scroll::scroll_candidates(tree, node)
        .into_iter()
        .find(|candidate| {
            tree.is_effectively_visible(*candidate)
                && tree.is_effectively_interactive(*candidate)
                && tree
                    .scroll_slot(*candidate)
                    .is_some_and(|slot| axis.is_none_or(|axis| slot.axes.supports(axis)))
        })
}

pub(crate) fn write_a11y_patch(
    tree: &mut NodeTree,
    node: NodeId,
    patch: crate::a11y::A11yPatch,
) -> bool {
    let previous = tree
        .a11y_of(node)
        .map_or_else(crate::a11y::A11yPatch::default, |slot| slot.patch.clone());
    if patch == previous {
        return false;
    }
    let affects_descendants = patch.affects_descendants(&previous);
    let declares_focus = patch.focused == Some(true);
    tree.set_a11y_patch(node, patch);
    if affects_descendants {
        COLLECTION_SEMANTICS_EPOCH.fetch_add(1, Ordering::Relaxed);
    }
    if declares_focus {
        tree.set_a11y_focus_declaration(Some(node));
    } else if tree.a11y_focus_declaration() == Some(node) {
        tree.set_a11y_focus_declaration(None);
    }
    tree.mark_a11y(node);
    if affects_descendants {
        tree.mark_subtree_a11y(node);
    }
    true
}

fn a11y_parent_for(
    tree: &NodeTree,
    node: NodeId,
    patch: Option<&A11yPatch>,
    context: &A11yBuildContext<'_>,
    diagnostics: &mut Vec<A11yDiagnostic>,
) -> Option<NodeId> {
    if let Some(requested) = patch.and_then(|patch| patch.a11y_parent) {
        let resolved = resolve_parent(tree, node, requested);
        if resolved != Some(requested) {
            diagnostics.push(A11yDiagnostic::InvalidA11yParent {
                node,
                parent: requested,
            });
        }
    }
    let parent = raw_a11y_parent(tree, node, patch, context)?;
    if raw_parent_cycle(tree, parent, node, context).is_some() {
        diagnostics.push(A11yDiagnostic::InvalidA11yParent { node, parent });
        return logical_a11y_parent(tree, node);
    }
    Some(parent)
}

fn effective_a11y_parent(
    tree: &NodeTree,
    node: NodeId,
    patch: Option<&A11yPatch>,
    context: &A11yBuildContext<'_>,
) -> Option<NodeId> {
    let parent = raw_a11y_parent(tree, node, patch, context)?;
    if raw_parent_cycle(tree, parent, node, context).is_some() {
        return logical_a11y_parent(tree, node);
    }
    Some(parent)
}

fn raw_a11y_parent(
    tree: &NodeTree,
    node: NodeId,
    patch: Option<&A11yPatch>,
    context: &A11yBuildContext<'_>,
) -> Option<NodeId> {
    patch
        .and_then(|patch| patch.a11y_parent)
        .and_then(|parent| resolve_parent(tree, node, parent))
        .or_else(|| {
            context
                .popup
                .logical_parent(node)
                .and_then(|parent| resolve_parent(tree, node, parent))
        })
        .or_else(|| logical_a11y_parent(tree, node))
}

fn raw_parent_cycle(
    tree: &NodeTree,
    parent: NodeId,
    node: NodeId,
    context: &A11yBuildContext<'_>,
) -> Option<NodeId> {
    let mut visited: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cursor = Some(parent);
    let mut steps = 0usize;
    while let Some(current) = cursor {
        if current == node {
            return Some(parent);
        }
        if visited.contains(&current) {
            return Some(parent);
        }
        if steps > tree.len() {
            return Some(parent);
        }
        visited.push(current);
        steps += 1;
        cursor = raw_a11y_parent(tree, current, patch_child(tree, current), context);
    }
    None
}

pub(crate) fn logical_a11y_parent(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let physical = tree
        .parent(node)
        .and_then(|parent| lifted_skip_container(tree, parent));
    let adopted = match declared_role(tree, node) {
        Some(A11yRole::Row) => nearest_ancestor_where(tree, node, |role| {
            matches!(role, A11yRole::Table | A11yRole::Grid)
        }),
        Some(A11yRole::Cell | A11yRole::ColumnHeader | A11yRole::RowHeader) => {
            nearest_ancestor_where(tree, node, |role| role == A11yRole::Row)
        }
        Some(A11yRole::TreeItem) => nearest_ancestor_where(tree, node, |role| {
            matches!(role, A11yRole::Tree | A11yRole::TreeItem)
        }),
        _ => None,
    };
    adopted.or(physical)
}

#[derive(Clone, Copy)]
enum RelatedFilter {
    Owned,
    Referenced,
}

fn related_ids(
    tree: &NodeTree,
    node: NodeId,
    targets: &[NodeId],
    filter: RelatedFilter,
    context: &A11yBuildContext<'_>,
    ids: &mut A11yIds,
    diagnostics: &mut Vec<A11yDiagnostic>,
) -> SmallVec<[A11yNodeId; 2]> {
    let mut out: SmallVec<[A11yNodeId; 2]> = SmallVec::new();
    for target in targets {
        if *target == node || tree.get(*target).is_err() {
            continue;
        }
        if matches!(filter, RelatedFilter::Owned) {
            let nested = is_physical_descendant(tree, node, *target)
                || effective_a11y_parent(tree, *target, patch_child(tree, *target), context)
                    == Some(node);
            if nested {
                continue;
            }
        }
        let key = identity_key(
            tree,
            *target,
            over_child(tree, *target),
            patch_child(tree, *target),
        );
        let id = ids.id_for(tree, *target, key, diagnostics);
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

fn lifted_skip_container(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if tree.hit_focus_skip(current) != crate::node::tree::HitFocusSkip::Container {
            return Some(current);
        }
        cursor = tree.parent(current);
    }
    None
}

fn tree_collection_root(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let mut outermost_item = None;
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        match declared_role(tree, current) {
            Some(A11yRole::Tree) => return Some(current),
            Some(A11yRole::TreeItem) => outermost_item = Some(current),
            _ => {}
        }
        cursor = tree.parent(current);
    }
    outermost_item
}

fn a11y_children(
    tree: &NodeTree,
    node: NodeId,
    role: A11yRole,
    tables: &mut CollectionSemanticsCache,
    context: &A11yBuildContext<'_>,
) -> Vec<NodeId> {
    let mut children = match role {
        A11yRole::Table | A11yRole::Grid => tables.table(tree, node).children.clone(),
        A11yRole::Row => {
            let Some(table) = nearest_ancestor_where(tree, node, |role| {
                matches!(role, A11yRole::Table | A11yRole::Grid)
            }) else {
                return build_row_entry(tree, node, 0).children;
            };
            let index = tables.table(tree, table);
            index
                .row_of
                .get(&node)
                .and_then(|position| index.rows.get(*position))
                .map_or_else(
                    || build_row_entry(tree, node, 0).children,
                    |row| row.children.clone(),
                )
        }
        A11yRole::Tree => tables
            .tree(tree, node)
            .children
            .get(&node)
            .cloned()
            .unwrap_or_default(),
        A11yRole::TreeItem => {
            let root = tree_collection_root(tree, node).unwrap_or(node);
            tables
                .tree(tree, root)
                .children
                .get(&node)
                .cloned()
                .unwrap_or_else(|| logical_physical_children(tree, node, context))
        }
        _ => logical_physical_children(tree, node, context),
    };
    for adopted in context.popup.adopted_children(node) {
        if !children.contains(adopted)
            && effective_a11y_parent(tree, *adopted, patch_child(tree, *adopted), context)
                == Some(node)
        {
            children.push(*adopted);
        }
    }
    if let Some(adopted) = context.patch_parents.get(&node) {
        for child in adopted {
            if !children.contains(child)
                && effective_a11y_parent(tree, *child, patch_child(tree, *child), context)
                    == Some(node)
            {
                children.push(*child);
            }
        }
    }
    children
}

fn logical_physical_children(
    tree: &NodeTree,
    node: NodeId,
    context: &A11yBuildContext<'_>,
) -> Vec<NodeId> {
    let mut children = Vec::with_capacity(tree.child_count(node));
    let mut stack: Vec<NodeId> = tree.children_ids(node).rev().collect();
    while let Some(child) = stack.pop() {
        if tree.hit_focus_skip(child) == crate::node::tree::HitFocusSkip::Container {
            stack.extend(tree.children_ids(child).rev());
            continue;
        }
        if effective_a11y_parent(tree, child, patch_child(tree, child), context) == Some(node) {
            children.push(child);
        }
    }
    children
}

fn hidden_by_skipped_ancestors(tree: &NodeTree, node: NodeId, a11y_parent: Option<NodeId>) -> bool {
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if Some(current) == a11y_parent {
            return false;
        }
        if tree.hit_focus_skip(current) == crate::node::tree::HitFocusSkip::Container {
            return false;
        }
        let Ok(target) = tree.get(current) else {
            return false;
        };
        let slot = tree.a11y_of(current);
        let over = slot.and_then(|slot| slot.over.as_ref());
        let patch = slot.map(|slot| &slot.patch);
        let hidden = patch
            .and_then(|patch| patch.hidden)
            .unwrap_or_else(|| over.is_some_and(|over| over.hidden));
        if hidden
            || target.style_patch().visible == Some(false)
            || matches!(target.style().inner().display, taffy::style::Display::None)
        {
            return true;
        }
        cursor = tree.parent(current);
    }
    false
}

fn hidden_outside_modal_scope(tree: &NodeTree, node: NodeId, context: &A11yPopupContext) -> bool {
    if node == tree.root() || !context.has_modal_scope() || context.in_modal_scope(tree, node) {
        return false;
    }
    let roots = context.modal_roots();
    if roots
        .iter()
        .any(|scope| tree.get(*scope).is_ok() && tree.is_ancestor(node, *scope))
    {
        return false;
    }
    let Some(parent) = tree.parent(node) else {
        return false;
    };
    parent == tree.root()
        || roots
            .iter()
            .any(|scope| tree.get(*scope).is_ok() && tree.is_ancestor(parent, *scope))
}

fn hidden_menu_separator(
    tree: &NodeTree,
    node: NodeId,
    role: A11yRole,
    context: &A11yBuildContext<'_>,
) -> bool {
    if role != A11yRole::Separator {
        return false;
    }
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        let overlay_role = context.overlay(current).and_then(|overlay| overlay.role);
        if overlay_role.is_some_and(|role| matches!(role, A11yRole::Menu | A11yRole::MenuBar))
            || matches!(
                declared_role(tree, current),
                Some(A11yRole::Menu | A11yRole::MenuBar)
            )
        {
            return true;
        }
        cursor = tree.parent(current);
    }
    false
}

pub(crate) fn modal_path_nodes(
    tree: &NodeTree,
    context: &A11yPopupContext,
) -> SmallVec<[NodeId; 16]> {
    let mut path: SmallVec<[NodeId; 16]> = SmallVec::new();
    for scope in context.modal_roots() {
        let mut cursor = Some(*scope);
        while let Some(node) = cursor {
            if !path.contains(&node) {
                path.push(node);
            }
            cursor = tree.parent(node);
        }
    }
    path
}

pub(crate) fn mark_modal_scope_changes(
    tree: &mut NodeTree,
    previous_path: &[NodeId],
    next: &A11yPopupContext,
) {
    let mut frontier: SmallVec<[NodeId; 32]> = SmallVec::new();
    let current = modal_path_nodes(tree, next);
    for node in previous_path.iter().chain(current.iter()) {
        if tree.get(*node).is_ok() {
            frontier.push(*node);
        }
    }
    frontier.push(tree.root());
    for node in frontier {
        tree.mark_a11y(node);
        if let Some(parent) = tree.parent(node) {
            let siblings: SmallVec<[NodeId; 8]> = tree.children_ids(parent).collect();
            for sibling in siblings {
                if sibling != node {
                    tree.mark_a11y(sibling);
                }
            }
        }
        let children: SmallVec<[NodeId; 8]> = tree.children_ids(node).collect();
        for child in children {
            tree.mark_a11y(child);
        }
    }
}

fn derive_table_semantics(
    tree: &NodeTree,
    node: NodeId,
    role: A11yRole,
    over: Option<&A11yOverride>,
    patch: Option<&A11yPatch>,
    tables: &mut CollectionSemanticsCache,
) -> TableSemantics {
    let mut semantics = TableSemantics {
        row_index: patch
            .and_then(|patch| patch.row_index)
            .or_else(|| over.and_then(|over| over.row_index)),
        column_index: patch
            .and_then(|patch| patch.column_index)
            .or_else(|| over.and_then(|over| over.column_index)),
        row_count: patch
            .and_then(|patch| patch.row_count)
            .or_else(|| over.and_then(|over| over.row_count)),
        column_count: patch
            .and_then(|patch| patch.column_count)
            .or_else(|| over.and_then(|over| over.column_count)),
    };
    match role {
        A11yRole::Table | A11yRole::Grid => {
            let index = tables.table(tree, node);
            if semantics.row_count.is_none() {
                semantics.row_count = index.row_count;
            }
            if semantics.column_count.is_none() {
                semantics.column_count = index.column_count;
            }
        }
        A11yRole::Row => {
            let Some(table) = nearest_ancestor_where(tree, node, |role| {
                matches!(role, A11yRole::Table | A11yRole::Grid)
            }) else {
                return semantics;
            };
            if semantics.row_index.is_none() || semantics.row_count.is_none() {
                let index = tables.table(tree, table);
                if semantics.row_index.is_none() {
                    semantics.row_index = index
                        .row_of
                        .get(&node)
                        .and_then(|position| index.rows.get(*position))
                        .map(|row| row.index);
                }
                if semantics.row_count.is_none() {
                    semantics.row_count = declared_row_count(tree, table).or(index.row_count);
                }
            }
        }
        A11yRole::Cell | A11yRole::ColumnHeader | A11yRole::RowHeader => {
            let Some(row) = nearest_ancestor_where(tree, node, |role| role == A11yRole::Row) else {
                if semantics.column_index.is_none() {
                    semantics.column_index = cell_sibling_index(tree, node);
                }
                return semantics;
            };
            if let Some(table) = nearest_ancestor_where(tree, row, |role| {
                matches!(role, A11yRole::Table | A11yRole::Grid)
            }) && (semantics.row_index.is_none()
                || semantics.column_index.is_none()
                || semantics.row_count.is_none()
                || semantics.column_count.is_none())
            {
                let index = tables.table(tree, table);
                let row_entry = index
                    .row_of
                    .get(&row)
                    .and_then(|position| index.rows.get(*position));
                if semantics.row_index.is_none() {
                    semantics.row_index = row_entry.map(|row| row.index);
                }
                if semantics.column_index.is_none() {
                    semantics.column_index =
                        row_entry.and_then(|row| row.column_of.get(&node).copied());
                }
                if semantics.row_count.is_none() {
                    semantics.row_count = declared_row_count(tree, table).or(index.row_count);
                }
                if semantics.column_count.is_none() {
                    semantics.column_count =
                        declared_column_count(tree, table).or(index.column_count);
                }
            }
            if semantics.column_index.is_none() {
                semantics.column_index = cell_sibling_index(tree, node);
            }
        }
        _ => {}
    }
    semantics
}

fn cell_sibling_index(tree: &NodeTree, node: NodeId) -> Option<usize> {
    let parent = tree.parent(node)?;
    let mut index = 0usize;
    for child in tree.children_ids(parent) {
        if child == node {
            return Some(index);
        }
        if matches!(
            declared_role(tree, child),
            Some(A11yRole::Cell | A11yRole::ColumnHeader | A11yRole::RowHeader)
        ) {
            index += 1;
        }
    }
    None
}

fn declared_row_count(tree: &NodeTree, table: NodeId) -> Option<usize> {
    let slot = tree.a11y_of(table)?;
    slot.patch
        .row_count
        .or_else(|| slot.over.as_ref().and_then(|over| over.row_count))
}

fn declared_column_count(tree: &NodeTree, table: NodeId) -> Option<usize> {
    let slot = tree.a11y_of(table)?;
    slot.patch
        .column_count
        .or_else(|| slot.over.as_ref().and_then(|over| over.column_count))
}

pub(crate) fn collect_subtree(tree: &NodeTree, root: NodeId, out: &mut SmallVec<[NodeId; 16]>) {
    let mut stack: SmallVec<[NodeId; 16]> = SmallVec::new();
    stack.push(root);
    while let Some(current) = stack.pop() {
        if tree.get(current).is_err() {
            continue;
        }
        out.push(current);
        for child in tree.children_ids(current).rev() {
            stack.push(child);
        }
    }
}

pub(crate) fn push_logical_ancestors(
    tree: &NodeTree,
    from: NodeId,
    context: &A11yBuildContext<'_>,
    out: &mut SmallVec<[NodeId; 16]>,
) {
    let mut cursor = context.parent_of(tree, from);
    let mut steps = 0usize;
    while let Some(current) = cursor {
        out.push(current);
        steps += 1;
        if steps > tree.len() {
            break;
        }
        cursor = context.parent_of(tree, current);
    }
}

pub(crate) fn logical_depth_of(
    tree: &NodeTree,
    node: NodeId,
    context: &A11yBuildContext<'_>,
) -> usize {
    context.depth_of(tree, node)
}

pub(crate) fn resolve_focus(tree: &NodeTree, focus: Option<NodeId>) -> (NodeId, Option<NodeId>) {
    match focus {
        Some(node) if tree.get(node).is_ok() => (
            lifted_skip_container(tree, node).unwrap_or_else(|| tree.root()),
            None,
        ),
        Some(node) => (tree.root(), Some(node)),
        None => (tree.root(), None),
    }
}

#[cfg(test)]
mod tests {
    use smallvec::SmallVec;

    use super::{collect_subtree, identity_key, resolve_focus};
    use crate::{
        a11y::{
            A11yAction, A11yOrientation, A11yOverride, A11yPatch, A11yRole, A11ySort,
            identity::{A11yIds, A11yKey},
        },
        interaction::{ScrollAxes, ScrollSlot, VirtualSlot},
        math::{DevicePixelRatio, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
        node::{
            builder::NodeBuilder,
            id::NodeId,
            tree::{HitFocusSkip, LayoutBox, NodeTree},
        },
        paint::style::StylePatch,
        text::TextStylePatch,
    };

    fn chain(tree: &mut NodeTree) -> (NodeId, NodeId, NodeId) {
        let root = tree.root();
        let parent = NodeBuilder::boxed().build(tree, root).expect("parent");
        let child = NodeBuilder::boxed().build(tree, parent).expect("child");
        (root, parent, child)
    }

    #[test]
    fn live_region_reaches_the_accesskit_node() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let price = NodeBuilder::boxed()
            .a11y(crate::a11y::A11yOverride {
                role: Some(crate::a11y::A11yRole::Label),
                label: Some(smol_str::SmolStr::new_static("BTC 42000")),
                live: Some(crate::a11y::A11yLive::Polite),
                ..crate::a11y::A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("price");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let node = super::node_a11y(
            &tree,
            price,
            crate::math::DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert_eq!(node.live, Some(crate::a11y::A11yLive::Polite));
        let ak = crate::a11y::adapter::to_accesskit(&node);
        assert_eq!(ak.live(), Some(accesskit::Live::Polite));
    }
    #[test]
    fn numeric_value_reaches_the_accesskit_node() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let slider = NodeBuilder::boxed()
            .a11y(crate::a11y::A11yOverride {
                role: Some(crate::a11y::A11yRole::Slider),
                label: Some(smol_str::SmolStr::new_static("volume")),
                numeric_value: Some(37.0),
                min_numeric_value: Some(0.0),
                max_numeric_value: Some(100.0),
                numeric_value_step: Some(1.0),
                numeric_value_jump: Some(10.0),
                ..crate::a11y::A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("slider");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let node = super::node_a11y(
            &tree,
            slider,
            crate::math::DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert_eq!(node.numeric_value, Some(37.0));
        assert_eq!(node.max_numeric_value, Some(100.0));
        let ak = crate::a11y::adapter::to_accesskit(&node);
        assert_eq!(ak.numeric_value(), Some(37.0));
        assert_eq!(ak.min_numeric_value(), Some(0.0));
        assert_eq!(ak.max_numeric_value(), Some(100.0));
        assert_eq!(ak.numeric_value_step(), Some(1.0));
        assert_eq!(ak.numeric_value_jump(), Some(10.0));
    }
    #[test]
    fn row_and_column_semantics_come_from_the_static_override() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let row = NodeBuilder::boxed()
            .a11y(crate::a11y::A11yOverride {
                role: Some(crate::a11y::A11yRole::Row),
                row_index: Some(3),
                row_count: Some(100),
                ..crate::a11y::A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("row");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let node = super::node_a11y(
            &tree,
            row,
            crate::math::DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert_eq!(node.row_index, Some(3));
        assert_eq!(node.row_count, Some(100));
        assert_eq!(node.column_index, None, "未声明列语义时不得凭空编造");
        let ak = crate::a11y::adapter::to_accesskit(&node);
        assert_eq!(ak.row_index(), Some(3));
        assert_eq!(ak.row_count(), Some(100));
    }

    #[test]
    fn collect_subtree_is_dfs_preorder() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        let sibling = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("sibling");
        let mut out = SmallVec::new();
        collect_subtree(&tree, root, &mut out);
        assert_eq!(out.as_slice(), &[root, parent, child, sibling]);
    }

    #[test]
    fn resolve_focus_falls_back_to_root() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        assert_eq!(resolve_focus(&tree, None), (root, None));
        let node = NodeBuilder::boxed().build(&mut tree, root).expect("node");
        assert_eq!(resolve_focus(&tree, Some(node)), (node, None));
    }

    #[test]
    fn resolve_focus_reports_a_removed_target() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let doomed = NodeBuilder::boxed().build(&mut tree, root).expect("node");
        tree.remove(doomed).expect("remove");
        let (focus, missing) = resolve_focus(&tree, Some(doomed));
        assert_eq!(focus, root, "陈旧焦点必须回退到根");
        assert_eq!(missing, Some(doomed), "并记一条 MissingFocusTarget");
    }

    #[test]
    fn resolve_focus_skips_non_projectable_nodes() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let panel = NodeBuilder::boxed().build(&mut tree, root).expect("panel");
        assert_eq!(
            resolve_focus(&tree, Some(panel)),
            (panel, None),
            "可投影节点必须直接命中"
        );
        let container = NodeBuilder::boxed()
            .hit_focus_skip(HitFocusSkip::Container)
            .build(&mut tree, panel)
            .expect("container");
        assert_eq!(
            resolve_focus(&tree, Some(container)),
            (panel, None),
            "不可投影节点必须上溯到最近的可投影祖先"
        );
        let outer = NodeBuilder::boxed()
            .hit_focus_skip(HitFocusSkip::Container)
            .build(&mut tree, root)
            .expect("outer");
        let inner = NodeBuilder::boxed()
            .hit_focus_skip(HitFocusSkip::Container)
            .build(&mut tree, outer)
            .expect("inner");
        assert_eq!(
            resolve_focus(&tree, Some(inner)),
            (root, None),
            "全链不可投影必须回退 root"
        );
    }

    #[test]
    fn virtual_row_identity_uses_item_keys_and_row_relative_paths() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let list = NodeBuilder::boxed().build(&mut tree, root).expect("list");
        let mut slot = VirtualSlot::new(px(20.0), 0);
        slot.count = 3;
        tree.ensure_interaction(list)
            .expect("interaction")
            .virtual_list = Some(slot);
        tree.set_virtual_keys(list, vec![11, 22, 33]);
        let row = NodeBuilder::boxed().build(&mut tree, list).expect("row");
        tree.virtual_slot_mut(list).expect("virtual slot").mounted = vec![(1, row)];
        let child = NodeBuilder::boxed().build(&mut tree, row).expect("child");
        let sibling = NodeBuilder::boxed()
            .build(&mut tree, child)
            .expect("sibling");
        let grandchild = NodeBuilder::boxed()
            .build(&mut tree, child)
            .expect("grandchild");
        assert_eq!(
            identity_key(&tree, row, None, None),
            Some(A11yKey::VirtualRow { list, key: 22 }),
            "行身份必须取 item key，而不是挂载序号"
        );
        assert_eq!(
            identity_key(&tree, child, None, None),
            Some(A11yKey::VirtualRowDescendant {
                list,
                key: 22,
                path: smallvec::smallvec![0],
            }),
            "行内后代必须带行相对路径"
        );
        assert_eq!(
            identity_key(&tree, grandchild, None, None),
            Some(A11yKey::VirtualRowDescendant {
                list,
                key: 22,
                path: smallvec::smallvec![0, 1],
            })
        );
        assert_eq!(
            identity_key(&tree, sibling, None, None),
            Some(A11yKey::VirtualRowDescendant {
                list,
                key: 22,
                path: smallvec::smallvec![0, 0],
            }),
            "同一父下不同位置必须是不同身份"
        );
        assert!(
            identity_key(&tree, root, None, None).is_none(),
            "虚拟列表之外的身份仍由引擎 NodeId 承担"
        );
    }

    #[test]
    fn table_semantics_are_derived_from_structure() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                label: Some(smol_str::SmolStr::new_static("行情")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");

        fn snapshot(tree: &NodeTree, node: NodeId) -> crate::a11y::A11yNode {
            let mut diagnostics = Vec::new();
            let mut ids = A11yIds::new();
            super::node_a11y(
                tree,
                node,
                DevicePixelRatio::ONE,
                "",
                &mut ids,
                &mut diagnostics,
            )
            .expect("snapshot")
        }

        let mut rows = Vec::new();
        let mut cells = Vec::new();
        for index in 0..5 {
            let row = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::Row),
                    ..A11yOverride::default()
                })
                .build(&mut tree, table)
                .expect("row");
            rows.push(row);
            for column in 0..3 {
                let role = if index == 0 {
                    A11yRole::ColumnHeader
                } else {
                    A11yRole::Cell
                };
                let cell = NodeBuilder::boxed()
                    .a11y(A11yOverride {
                        role: Some(role),
                        ..A11yOverride::default()
                    })
                    .build(&mut tree, row)
                    .expect("cell");
                cells.push((cell, index, column));
            }
        }

        let table_snapshot = snapshot(&tree, table);
        assert_eq!(table_snapshot.row_count, Some(5), "行数从 Row 子节点数推导");
        assert_eq!(
            table_snapshot.column_count,
            Some(3),
            "列数从行里的 Cell 数最大值推导"
        );

        for (cell, row_index, column_index) in cells {
            let cell_snapshot = snapshot(&tree, cell);
            assert_eq!(cell_snapshot.row_index, Some(row_index), "行号自动推导");
            assert_eq!(
                cell_snapshot.column_index,
                Some(column_index),
                "列号自动推导（含表头行）"
            );
            assert_eq!(cell_snapshot.row_count, Some(5));
            assert_eq!(cell_snapshot.column_count, Some(3));
        }
        assert_eq!(snapshot(&tree, rows[3]).row_index, Some(3));
        let header = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::ColumnHeader),
                label: Some(smol_str::SmolStr::new_static("价格")),
                sort: Some(A11ySort::Descending),
                ..A11yOverride::default()
            })
            .build(&mut tree, rows[0])
            .expect("header");
        let header_snapshot = snapshot(&tree, header);
        let ak = crate::a11y::adapter::to_accesskit(&header_snapshot);
        assert_eq!(ak.role(), accesskit::Role::ColumnHeader);
        assert_eq!(
            ak.sort_direction(),
            Some(accesskit::SortDirection::Descending)
        );
        assert_eq!(snapshot(&tree, table).column_count, Some(4));
    }

    #[test]
    fn a_large_table_builds_the_semantics_index_once() {
        const ROWS: usize = 5000;
        const COLS: usize = 8;
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let mut last_row = None;
        let mut last_cell = None;
        for row_index in 0..ROWS {
            let row = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::Row),
                    ..A11yOverride::default()
                })
                .build(&mut tree, table)
                .expect("row");
            for column_index in 0..COLS {
                let cell = NodeBuilder::boxed()
                    .a11y(A11yOverride {
                        role: Some(A11yRole::Cell),
                        ..A11yOverride::default()
                    })
                    .build(&mut tree, row)
                    .expect("cell");
                if row_index + 1 == ROWS && column_index + 1 == COLS {
                    last_cell = Some(cell);
                }
            }
            if row_index + 1 == ROWS {
                last_row = Some(row);
            }
        }

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let mut diagnostics = Vec::new();
        let table_node = super::node_a11y_with_cache(
            &tree,
            table,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("table snapshot");
        assert_eq!(table_node.row_count, Some(ROWS));
        assert_eq!(table_node.column_count, Some(COLS));

        let row_node = super::node_a11y_with_cache(
            &tree,
            last_row.expect("last row"),
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("row snapshot");
        assert_eq!(row_node.row_index, Some(ROWS - 1));
        assert_eq!(row_node.row_count, Some(ROWS));

        let cell_node = super::node_a11y_with_cache(
            &tree,
            last_cell.expect("last cell"),
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("cell snapshot");
        assert_eq!(cell_node.row_index, Some(ROWS - 1));
        assert_eq!(cell_node.column_index, Some(COLS - 1));
        assert_eq!(cell_node.row_count, Some(ROWS));
        assert_eq!(cell_node.column_count, Some(COLS));
    }

    #[test]
    fn declared_table_semantics_share_one_structure_scan() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                row_count: Some(1),
                column_count: Some(1),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let row = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                row_index: Some(0),
                row_count: Some(1),
                ..A11yOverride::default()
            })
            .build(&mut tree, table)
            .expect("row");
        let cell = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Cell),
                row_index: Some(0),
                column_index: Some(0),
                row_count: Some(1),
                column_count: Some(1),
                ..A11yOverride::default()
            })
            .build(&mut tree, row)
            .expect("cell");

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let mut diagnostics = Vec::new();
        for (node, expected) in [
            (table, (Some(1), None, None)),
            (row, (Some(1), Some(0), None)),
            (cell, (Some(1), Some(0), Some(0))),
        ] {
            let record = super::node_a11y_with_cache(
                &tree,
                node,
                DevicePixelRatio::ONE,
                "",
                &mut ids,
                &mut tables,
                &mut diagnostics,
            )
            .expect("snapshot");
            assert_eq!(
                (record.row_count, record.row_index, record.column_index),
                expected,
                "node {node:?}"
            );
        }
    }

    #[test]
    fn collection_semantics_cache_tracks_structure_and_role_changes() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let first = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                ..A11yOverride::default()
            })
            .build(&mut tree, table)
            .expect("row");
        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let mut diagnostics = Vec::new();
        let first_record = super::node_a11y_with_cache(
            &tree,
            first,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("row");
        assert_eq!(first_record.row_count, Some(1));

        let second = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                ..A11yOverride::default()
            })
            .build(&mut tree, table)
            .expect("row");
        let second_record = super::node_a11y_with_cache(
            &tree,
            second,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("row");
        assert_eq!(
            second_record.row_count,
            Some(2),
            "结构变化后同一份缓存必须按新结构重建（不得沿用旧 row_count）"
        );

        super::write_a11y_patch(
            &mut tree,
            second,
            A11yPatch {
                role: Some(A11yRole::Cell),
                ..A11yPatch::default()
            },
        );
        let table_record = super::node_a11y_with_cache(
            &tree,
            table,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("table");
        assert_eq!(
            table_record.row_count,
            Some(1),
            "动态 role 变化后集合语义必须失效重建（行变为非集合行）"
        );
    }

    #[test]
    fn a_cell_directly_under_a_table_keeps_its_sibling_column_index() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let cell = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Cell),
                ..A11yOverride::default()
            })
            .build(&mut tree, table)
            .expect("cell");
        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let mut diagnostics = Vec::new();
        let record = super::node_a11y_with_cache(
            &tree,
            cell,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut tables,
            &mut diagnostics,
        )
        .expect("cell snapshot");
        assert_eq!(record.column_index, Some(0));
    }

    #[test]
    fn text_runs_expose_grapheme_lengths_and_caret() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let input = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TextInput),
                label: Some(smol_str::SmolStr::new_static("数量")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("input");
        let text = NodeBuilder::text("价🌍ab", TextStylePatch::new(px(12.0)))
            .build(&mut tree, input)
            .expect("text");
        tree.set_a11y_patch(
            text,
            crate::a11y::A11yPatch {
                selection: Some(crate::a11y::A11yTextSelection {
                    anchor: 7,
                    focus: 7,
                }),
                ..crate::a11y::A11yPatch::default()
            },
        );
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let snapshot = super::node_a11y(
            &tree,
            text,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert_eq!(snapshot.role, A11yRole::TextRun, "输入框内的文本是 TextRun");
        assert_eq!(
            snapshot.character_lengths,
            vec![3, 4, 1, 1],
            "grapheme 字节长度（CJK 3 / emoji 4）"
        );
        assert_eq!(
            snapshot.text_selection,
            Some(crate::a11y::A11yTextSelection {
                anchor: 2,
                focus: 2
            }),
            "字节偏移 7 → grapheme 下标 2"
        );
        let ak = crate::a11y::adapter::to_accesskit(&snapshot);
        assert_eq!(ak.character_lengths(), &[3, 4, 1, 1]);
        assert_eq!(ak.value(), Some("价🌍ab"));
        let selection = ak.text_selection().expect("text_selection");
        assert_eq!(selection.focus.character_index, 2);
        assert_eq!(
            selection.focus.node,
            accesskit::NodeId(snapshot.id.get()),
            "TextPosition.node 必须是 TextRun 自己"
        );
    }

    #[test]
    fn empty_text_has_no_grapheme_lengths() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let text = NodeBuilder::text("", TextStylePatch::new(px(12.0)))
            .build(&mut tree, root)
            .expect("text");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let snapshot = super::node_a11y(
            &tree,
            text,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert!(snapshot.character_lengths.is_empty());
        assert!(snapshot.text_selection.is_none());
    }

    #[test]
    fn custom_actions_are_registered_on_the_accesskit_node() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let row = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Button),
                label: Some(smol_str::SmolStr::new_static("BTC/USDT")),
                actions: Some(vec![
                    crate::a11y::A11yAction::Click,
                    crate::a11y::A11yAction::Custom(7),
                ]),
                custom_actions: vec![crate::a11y::A11yCustomAction {
                    id: 7,
                    label: smol_str::SmolStr::new_static("加入自选"),
                }],
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("row");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let snapshot = super::node_a11y(
            &tree,
            row,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ak = crate::a11y::adapter::to_accesskit(&snapshot);
        assert!(ak.supports_action(accesskit::Action::CustomAction));
        assert_eq!(ak.custom_actions().len(), 1);
        assert_eq!(ak.custom_actions()[0].id, 7);
        assert_eq!(ak.custom_actions()[0].description, "加入自选");
    }

    #[test]
    fn unregistered_custom_actions_are_diagnosed() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Button),
                label: Some(smol_str::SmolStr::new_static("x")),
                actions: Some(vec![crate::a11y::A11yAction::Custom(3)]),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("node");
        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let _ = super::node_a11y(
            &tree,
            node,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("snapshot");
        assert!(
            diagnostics.iter().any(|diagnostic| matches!(
                diagnostic,
                crate::a11y::A11yDiagnostic::UnregisteredCustomAction { id: 3, .. }
            )),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn snapshot_ids_are_stable_across_calls() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = NodeBuilder::boxed().build(&mut tree, root).expect("a");
        let second = NodeBuilder::boxed().build(&mut tree, root).expect("b");
        let mut ids = A11yIds::new();
        let mut diagnostics = Vec::new();
        let a = super::node_a11y(
            &tree,
            first,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("a snapshot");
        let b = super::node_a11y(
            &tree,
            second,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("b snapshot");
        let a2 = super::node_a11y(
            &tree,
            first,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("a again");
        assert_eq!(a.id, a2.id, "同一节点跨帧 id 必须不变");
        assert_ne!(a.id, b.id, "不同节点不得共享 id");
        assert_eq!(a.parent, ids.stable_of(root), "父 id 来自同一分配器");
        assert_eq!(ids.sizes().0, 3, "root + first + second 各一个引擎绑定");
    }

    #[test]
    fn text_selection_only_lives_on_text_run() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let input = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TextInput),
                label: Some(smol_str::SmolStr::new_static("搜索")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("input");
        let text = NodeBuilder::text("价🌍ab", TextStylePatch::new(px(12.0)))
            .build(&mut tree, input)
            .expect("text run");
        let selection = crate::a11y::A11yTextSelection {
            anchor: 0,
            focus: 3,
        };
        tree.set_a11y_patch(
            input,
            crate::a11y::A11yPatch {
                selection: Some(selection),
                ..crate::a11y::A11yPatch::default()
            },
        );
        tree.set_a11y_patch(
            text,
            crate::a11y::A11yPatch {
                selection: Some(selection),
                ..crate::a11y::A11yPatch::default()
            },
        );

        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let input_snapshot = super::node_a11y(
            &tree,
            input,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("input snapshot");
        assert!(
            input_snapshot.character_lengths.is_empty(),
            "输入框不携带字符语义（由子 TextRun 承担）"
        );
        assert_eq!(
            input_snapshot.text_selection, None,
            "打在输入框上的选区必须被忽略（consumer 只认 TextPosition.node = TextRun）"
        );
        assert!(input_snapshot.actions.contains(&A11yAction::SetValue));
        assert!(
            input_snapshot
                .actions
                .contains(&A11yAction::SetTextSelection),
            "含 TextRun 子节点的输入框必须宣告 SetTextSelection（consumer supports_text_ranges 同款判据）"
        );

        let run_snapshot = super::node_a11y(
            &tree,
            text,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("text run snapshot");
        assert_eq!(run_snapshot.role, A11yRole::TextRun);
        assert_eq!(run_snapshot.character_lengths, vec![3, 4, 1, 1]);
        assert!(
            run_snapshot.character_positions.is_empty() && run_snapshot.character_widths.is_empty(),
            "未 shape 的文本不得输出 character_positions/widths"
        );
        assert_eq!(
            run_snapshot.text_selection,
            Some(crate::a11y::A11yTextSelection {
                anchor: 0,
                focus: 1
            }),
            "字节 3（emoji 之后）= grapheme 1"
        );
        assert!(
            run_snapshot.actions.contains(&A11yAction::SetTextSelection),
            "TextRun 默认宣告 SetTextSelection"
        );
    }
    fn snapshot_with(
        tree: &NodeTree,
        node: NodeId,
        ids: &mut A11yIds,
        tables: &mut super::CollectionSemanticsCache,
    ) -> crate::a11y::A11yNode {
        let mut diagnostics = Vec::new();
        super::node_a11y_with_cache(
            tree,
            node,
            DevicePixelRatio::ONE,
            "",
            ids,
            tables,
            &mut diagnostics,
        )
        .expect("snapshot")
    }

    fn assert_single_parent_per_node(
        tree: &NodeTree,
        ids: &mut A11yIds,
        tables: &mut super::CollectionSemanticsCache,
    ) {
        let mut subtree = SmallVec::new();
        super::collect_subtree(tree, tree.root(), &mut subtree);
        let records: Vec<crate::a11y::A11yNode> = subtree
            .iter()
            .map(|node| snapshot_with(tree, *node, ids, tables))
            .collect();
        let by_id: ahash::HashMap<crate::a11y::A11yNodeId, &crate::a11y::A11yNode> =
            records.iter().map(|record| (record.id, record)).collect();
        assert_eq!(by_id.len(), records.len(), "a11y id 必须唯一");
        let mut parent_of: ahash::HashMap<crate::a11y::A11yNodeId, crate::a11y::A11yNodeId> =
            ahash::HashMap::default();
        for record in &records {
            for child in &record.children {
                let Some(child_record) = by_id.get(child) else {
                    panic!(
                        "节点 {:?} 的 children 里有未知子节点 {child:?}（不可达 / 孤儿）",
                        record.engine
                    );
                };
                if let Some(previous) = parent_of.insert(*child, record.id) {
                    assert_eq!(
                        previous, record.id,
                        "节点 {:?} 同时挂在 {previous:?} 与 {:?} 两个父下",
                        child_record.engine, record.id
                    );
                }
            }
        }
        for record in &records {
            let Some(parent) = record.parent else {
                continue;
            };
            let Some(parent_record) = by_id.get(&parent) else {
                continue;
            };
            assert!(
                parent_record.children.contains(&record.id),
                "节点 {:?} 的父 {parent:?} 没有把它列进 children（孤儿）",
                record.engine
            );
        }
    }

    #[test]
    fn a_virtualized_table_hangs_rows_under_the_table() {
        const FIRST: usize = 10;
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                label: Some(smol_str::SmolStr::new_static("行情")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let header = NodeBuilder::boxed()
            .build(&mut tree, table)
            .expect("header");
        let header_row = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                ..A11yOverride::default()
            })
            .build(&mut tree, header)
            .expect("header row");
        let _header_cell = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::ColumnHeader),
                label: Some(smol_str::SmolStr::new_static("价格")),
                ..A11yOverride::default()
            })
            .build(&mut tree, header_row)
            .expect("header cell");
        let list = NodeBuilder::boxed().build(&mut tree, table).expect("list");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, list)
            .expect("viewport");
        let mut rows = Vec::with_capacity(3);
        let mut cells = Vec::with_capacity(3);
        for _ in 0..3 {
            let row = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::Row),
                    ..A11yOverride::default()
                })
                .build(&mut tree, viewport)
                .expect("row");
            let column = NodeBuilder::boxed().build(&mut tree, row).expect("column");
            let cells_row = NodeBuilder::boxed()
                .build(&mut tree, column)
                .expect("cells row");
            let cell = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::Cell),
                    label: Some(smol_str::SmolStr::new_static("42")),
                    ..A11yOverride::default()
                })
                .build(&mut tree, cells_row)
                .expect("cell");
            rows.push(row);
            cells.push(cell);
        }
        let mut slot = crate::interaction::VirtualSlot::new(px(20.0), 0);
        slot.count = 100;
        slot.mounted = rows
            .iter()
            .enumerate()
            .map(|(offset, row)| (FIRST + offset, *row))
            .collect();
        tree.ensure_interaction(viewport)
            .expect("viewport interaction")
            .virtual_list = Some(slot);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let table_record = snapshot_with(&tree, table, &mut ids, &mut tables);
        fn stable(node: NodeId, ids: &A11yIds) -> crate::a11y::A11yNodeId {
            ids.stable_of(node).expect("stable id")
        }

        assert_eq!(
            table_record.children,
            vec![
                stable(header, &ids),
                stable(header_row, &ids),
                stable(list, &ids),
                stable(rows[0], &ids),
                stable(rows[1], &ids),
                stable(rows[2], &ids),
            ],
            "表的逻辑子节点必须是文档序里的行 + 未被领养走的包裹层"
        );
        assert_eq!(table_record.role, A11yRole::Table);
        assert_eq!(
            table_record.row_count,
            Some(101),
            "逻辑总行数 = 表头 1 行 + 行窗口的 100 个条目（含未挂载）"
        );
        assert_eq!(table_record.column_count, Some(1));

        let header_row_record = snapshot_with(&tree, header_row, &mut ids, &mut tables);
        assert_eq!(
            header_row_record.parent,
            Some(table_record.id),
            "表头行的 a11y 父也必须是 Table"
        );
        assert_eq!(header_row_record.row_index, Some(0), "表头行 = 第 0 行");
        assert_eq!(header_row_record.row_count, Some(101));
        for (offset, row) in rows.iter().enumerate() {
            let record = snapshot_with(&tree, *row, &mut ids, &mut tables);
            assert_eq!(
                record.parent,
                Some(table_record.id),
                "虚拟化表格的行必须挂到 Table 下（List 行窗口不是 a11y 父）"
            );
            assert_eq!(
                record.row_index,
                Some(1 + FIRST + offset),
                "行号 = 窗口基址（表头 1 行）+ 条目的逻辑下标"
            );
            assert_eq!(record.row_count, Some(101), "总数含未挂载的条目");
            let accesskit_node = crate::a11y::adapter::to_accesskit(&record);
            assert_eq!(accesskit_node.role(), accesskit::Role::Row);
            assert_eq!(accesskit_node.row_index(), Some(1 + FIRST + offset));
            assert_eq!(accesskit_node.row_count(), Some(101));
        }

        let viewport_record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(
            viewport_record.role,
            A11yRole::GenericContainer,
            "集合行窗口不得再自动声明 `List`（E15）"
        );
        assert!(
            viewport_record.children.is_empty(),
            "行被领养到 Table 后，行窗口不得再列出行"
        );

        for (offset, cell) in cells.iter().enumerate() {
            let record = snapshot_with(&tree, *cell, &mut ids, &mut tables);
            assert_eq!(record.parent, Some(stable(rows[offset], &ids)));
            assert_eq!(record.row_index, Some(1 + FIRST + offset));
            assert_eq!(record.column_index, Some(0));
            assert_eq!(record.column_count, Some(1));
            assert_eq!(record.row_count, Some(101));
        }
    }

    #[test]
    fn a_suppressed_row_window_lifts_its_scroll_semantics_to_the_table() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                label: Some(smol_str::SmolStr::new_static("行情")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let list = NodeBuilder::boxed().build(&mut tree, table).expect("list");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, list)
            .expect("viewport");
        let mut rows = Vec::with_capacity(2);
        for _ in 0..2 {
            rows.push(
                NodeBuilder::boxed()
                    .a11y(A11yOverride {
                        role: Some(A11yRole::Row),
                        ..A11yOverride::default()
                    })
                    .build(&mut tree, viewport)
                    .expect("row"),
            );
        }
        declare_virtual_window(&mut tree, viewport, 100, &[(0, rows[0]), (1, rows[1])]);
        tree.ensure_interaction(viewport)
            .expect("viewport interaction")
            .scroll = Some(crate::interaction::ScrollSlot {
            offset: crate::math::LogicalPoint::new(px(0.0), px(40.0)),
            content: crate::math::LogicalSize::new(px(0.0), px(2000.0)),
            axes: crate::interaction::ScrollAxes::Vertical,
            line_height: px(20.0),
        });

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let table_record = snapshot_with(&tree, table, &mut ids, &mut tables);
        let viewport_record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(
            viewport_record.role,
            A11yRole::GenericContainer,
            "被抑制的窗口仍是平台透明层（它的属性由集合根接管）"
        );

        let scroll = table_record
            .scroll
            .expect("集合根必须接管窗口的 scroll（E9 R2 后半）");
        assert_eq!(scroll.y, px(40.0));
        assert_eq!(scroll.y_max, px(2000.0));
        assert_eq!(scroll.orientation, Some(A11yOrientation::Vertical));
        assert!(
            table_record.clips_children,
            "滚动容器的裁剪感知必须随语义上提"
        );
        assert_eq!(table_record.size_of_set, Some(100));
        for action in [
            A11yAction::ScrollUp,
            A11yAction::ScrollDown,
            A11yAction::ScrollIntoView,
            A11yAction::SetScrollOffset,
        ] {
            assert!(
                table_record.actions.contains(&action),
                "集合根必须宣告 {action:?}（上提后的滚动动作）"
            );
        }
        assert_eq!(
            super::a11y_scroll_target(&tree, table, Some(ScrollAxes::Vertical)),
            Some(viewport),
            "集合根的滚动目标 = 上提的窗口（不是 Table 自身、更不是物理滚动祖先）"
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, rows[0], Some(ScrollAxes::Vertical)),
            Some(viewport),
            "行上的滚动动作仍落到窗口"
        );

        let ak = crate::a11y::adapter::to_accesskit(&table_record);
        assert_eq!(ak.scroll_y(), Some(40.0));
        assert_eq!(ak.scroll_y_max(), Some(2000.0));
        assert!(ak.clips_children());
        assert!(ak.supports_action(accesskit::Action::ScrollDown));
    }

    fn attach_vertical_scroll(tree: &mut NodeTree, node: NodeId) {
        tree.set_layout_for_test(
            node,
            LayoutBox {
                bounds: LogicalRect::new(px(0.0), px(0.0), px(100.0), px(80.0)),
                border: LogicalEdges::uniform(px(0.0)),
            },
        );
        tree.ensure_interaction(node).expect("interaction").scroll = Some(ScrollSlot {
            offset: LogicalPoint::ZERO,
            content: LogicalSize::new(px(100.0), px(400.0)),
            axes: ScrollAxes::Vertical,
            line_height: px(20.0),
        });
    }

    #[test]
    fn a_lifted_tree_scroll_target_filters_the_action_axis() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let tree_node = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                label: Some(smol_str::SmolStr::new_static("持仓")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("tree");
        let list = NodeBuilder::boxed()
            .build(&mut tree, tree_node)
            .expect("list");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, list)
            .expect("viewport");
        let item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                label: Some(smol_str::SmolStr::new_static("BTC")),
                ..A11yOverride::default()
            })
            .build(&mut tree, viewport)
            .expect("item");
        declare_virtual_window(&mut tree, viewport, 100, &[(0, item)]);
        attach_vertical_scroll(&mut tree, viewport);

        assert_eq!(
            super::a11y_scroll_target(&tree, tree_node, Some(ScrollAxes::Vertical)),
            Some(viewport),
            "集合根提升仍优先且轴匹配"
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, tree_node, Some(ScrollAxes::Horizontal)),
            None,
            "纵向提升窗口不得响应横向动作"
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, tree_node, None),
            Some(viewport),
            "None = 任意轴"
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, item, Some(ScrollAxes::Vertical)),
            Some(viewport)
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, item, Some(ScrollAxes::Horizontal)),
            None
        );

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let record = snapshot_with(&tree, tree_node, &mut ids, &mut tables);
        for action in [
            A11yAction::ScrollUp,
            A11yAction::ScrollDown,
            A11yAction::ScrollIntoView,
            A11yAction::SetScrollOffset,
        ] {
            assert!(
                record.actions.contains(&action),
                "纵向提升窗口必须宣告 {action:?}：{:?}",
                record.actions
            );
        }
        for action in [A11yAction::ScrollLeft, A11yAction::ScrollRight] {
            assert!(
                !record.actions.contains(&action),
                "纵向提升窗口不得宣告 {action:?}：{:?}",
                record.actions
            );
        }
        assert!(
            !crate::a11y::mapping::action_allowed(&tree, tree_node, A11yAction::ScrollLeft),
            "能力门禁必须在目标轴校验前拒绝跨轴动作"
        );
        assert!(crate::a11y::mapping::action_allowed(
            &tree,
            tree_node,
            A11yAction::ScrollDown
        ));

        let menu = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Menu),
                label: Some(smol_str::SmolStr::new_static("菜单")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("menu");
        let menu_list = NodeBuilder::boxed()
            .build(&mut tree, menu)
            .expect("menu list");
        let menu_viewport = NodeBuilder::boxed()
            .build(&mut tree, menu_list)
            .expect("menu viewport");
        let menu_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::MenuItem),
                label: Some(smol_str::SmolStr::new_static("复制")),
                ..A11yOverride::default()
            })
            .build(&mut tree, menu_viewport)
            .expect("menu item");
        declare_virtual_window(&mut tree, menu_viewport, 10, &[(0, menu_item)]);
        attach_vertical_scroll(&mut tree, menu_viewport);
        assert_eq!(
            super::a11y_scroll_target(&tree, menu, Some(ScrollAxes::Vertical)),
            Some(menu_viewport),
            "Menu 的纵向提升窗口仍是纵向动作目标"
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, menu, Some(ScrollAxes::Horizontal)),
            None,
            "Menu 的纵向提升窗口不得响应横向动作"
        );
    }

    #[test]
    fn a11y_scroll_target_skips_hidden_and_disabled_candidates() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = NodeBuilder::boxed().build(&mut tree, root).expect("outer");
        attach_vertical_scroll(&mut tree, outer);
        let wrapper = NodeBuilder::boxed()
            .build(&mut tree, outer)
            .expect("wrapper");
        let inner = NodeBuilder::boxed()
            .build(&mut tree, wrapper)
            .expect("inner");
        attach_vertical_scroll(&mut tree, inner);
        let child = NodeBuilder::boxed().build(&mut tree, inner).expect("child");

        tree.set_style_patch_for_test(
            wrapper,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, child, Some(ScrollAxes::Vertical)),
            Some(outer),
            "隐藏祖先下的候选必须被跳过"
        );

        tree.set_style_patch_for_test(
            wrapper,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, child, Some(ScrollAxes::Vertical)),
            Some(outer),
            "禁用祖先下的候选必须被跳过"
        );

        tree.set_style_patch_for_test(
            outer,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );
        assert_eq!(
            super::a11y_scroll_target(&tree, child, Some(ScrollAxes::Vertical)),
            None,
            "全部候选不可交互时不得返回目标"
        );
    }

    #[test]
    fn both_axis_scrollers_report_both_ranges_without_an_orientation() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let scroller = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("scroller");
        tree.set_layout_for_test(
            scroller,
            crate::node::tree::LayoutBox {
                bounds: crate::math::LogicalRect::new(px(0.0), px(0.0), px(120.0), px(80.0)),
                border: crate::math::LogicalEdges::uniform(px(0.0)),
            },
        );
        tree.ensure_interaction(scroller)
            .expect("interaction")
            .scroll = Some(crate::interaction::ScrollSlot {
            offset: crate::math::LogicalPoint::new(px(30.0), px(40.0)),
            content: crate::math::LogicalSize::new(px(1000.0), px(2000.0)),
            axes: crate::interaction::ScrollAxes::Both,
            line_height: px(20.0),
        });

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let record = snapshot_with(&tree, scroller, &mut ids, &mut tables);
        let scroll = record.scroll.expect("scroll");
        assert_eq!(scroll.x, px(30.0));
        assert_eq!(scroll.y, px(40.0));
        assert_eq!(scroll.x_max, px(880.0));
        assert_eq!(scroll.y_max, px(1920.0));
        assert_eq!(
            scroll.orientation, None,
            "Both 不得自动推导 orientation（O9/A-H3）"
        );
        let ak = crate::a11y::adapter::to_accesskit(&record);
        assert_eq!(ak.orientation(), None, "Both 只在显式声明时才设置方向");
    }

    #[test]
    fn tree_items_hang_under_the_tree_and_carry_their_state() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let tree_node = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                label: Some(smol_str::SmolStr::new_static("持仓")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("tree");
        let panel = NodeBuilder::boxed()
            .build(&mut tree, tree_node)
            .expect("panel");
        let item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                label: Some(smol_str::SmolStr::new_static("BTC")),
                ..A11yOverride::default()
            })
            .build(&mut tree, panel)
            .expect("item");
        let inner = NodeBuilder::boxed().build(&mut tree, item).expect("inner");
        let child_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                label: Some(smol_str::SmolStr::new_static("现货")),
                ..A11yOverride::default()
            })
            .build(&mut tree, inner)
            .expect("child item");
        let sibling = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                label: Some(smol_str::SmolStr::new_static("ETH")),
                ..A11yOverride::default()
            })
            .build(&mut tree, panel)
            .expect("sibling");
        tree.set_a11y_patch(
            item,
            crate::a11y::A11yPatch {
                expanded: Some(true),
                selected: Some(true),
                ..crate::a11y::A11yPatch::default()
            },
        );
        tree.set_a11y_patch(
            sibling,
            crate::a11y::A11yPatch {
                expanded: Some(false),
                ..crate::a11y::A11yPatch::default()
            },
        );
        tree.set_style_patch(
            sibling,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        fn stable(node: NodeId, ids: &A11yIds) -> crate::a11y::A11yNodeId {
            ids.stable_of(node).expect("stable id")
        }
        let tree_record = snapshot_with(&tree, tree_node, &mut ids, &mut tables);
        assert_eq!(tree_record.role, A11yRole::Tree);
        assert_eq!(
            tree_record.children,
            vec![
                stable(panel, &ids),
                stable(item, &ids),
                stable(sibling, &ids)
            ],
            "树项必须挂到 Tree 下（包裹层 panel 只是普通子节点）"
        );
        let item_record = snapshot_with(&tree, item, &mut ids, &mut tables);
        assert_eq!(item_record.parent, Some(tree_record.id), "树项的父是 Tree");
        assert_eq!(item_record.expanded, Some(true));
        assert_eq!(item_record.selected, Some(true));
        let child_record = snapshot_with(&tree, child_item, &mut ids, &mut tables);
        assert_eq!(
            child_record.parent,
            Some(item_record.id),
            "嵌套树项的父是最近的 TreeItem"
        );
        let sibling_record = snapshot_with(&tree, sibling, &mut ids, &mut tables);
        assert_eq!(sibling_record.parent, Some(tree_record.id));
        assert_eq!(sibling_record.expanded, Some(false));
        assert!(sibling_record.disabled, "禁用状态必须进 a11y 节点");
        let accesskit_item = crate::a11y::adapter::to_accesskit(&item_record);
        assert_eq!(accesskit_item.role(), accesskit::Role::TreeItem);
        assert_eq!(accesskit_item.is_expanded(), Some(true));
        assert_eq!(accesskit_item.is_selected(), Some(true));
        assert_eq!(
            crate::a11y::adapter::to_accesskit(&tree_record).role(),
            accesskit::Role::Tree
        );
    }

    #[test]
    fn a_hidden_row_window_hides_the_adopted_rows() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let window = NodeBuilder::boxed()
            .build(&mut tree, table)
            .expect("window");
        let row = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                ..A11yOverride::default()
            })
            .build(&mut tree, window)
            .expect("row");

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        assert!(
            !snapshot_with(&tree, row, &mut ids, &mut tables).hidden,
            "前置条件：未隐藏时行可见"
        );
        tree.set_a11y_patch(
            window,
            crate::a11y::A11yPatch {
                hidden: Some(true),
                ..crate::a11y::A11yPatch::default()
            },
        );
        assert!(
            snapshot_with(&tree, row, &mut ids, &mut tables).hidden,
            "被领养跳过的物理祖先隐藏时，行必须继承隐藏语义"
        );
    }

    #[test]
    fn a_non_row_virtual_window_inside_a_table_is_not_adopted_as_rows() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let list = NodeBuilder::boxed().build(&mut tree, table).expect("list");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, list)
            .expect("viewport");
        let mut items = Vec::with_capacity(3);
        for _ in 0..3 {
            items.push(
                NodeBuilder::boxed()
                    .a11y(A11yOverride {
                        role: Some(A11yRole::ListBoxOption),
                        ..A11yOverride::default()
                    })
                    .build(&mut tree, viewport)
                    .expect("item"),
            );
        }
        let mut slot = crate::interaction::VirtualSlot::new(px(20.0), 0);
        slot.count = 30;
        slot.mounted = items
            .iter()
            .enumerate()
            .map(|(index, item)| (index, *item))
            .collect();
        tree.ensure_interaction(viewport)
            .expect("viewport interaction")
            .virtual_list = Some(slot);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let table_record = snapshot_with(&tree, table, &mut ids, &mut tables);
        assert_eq!(
            table_record.row_count, None,
            "非行窗口的 slot.count 不得计入 row_count（旧实现虚增成 30）"
        );
        assert_eq!(table_record.column_count, None);
        assert_eq!(
            table_record.children,
            vec![ids.stable_of(list).expect("list id")],
            "非行窗口的挂载项不得被领养到 Table 下"
        );
        let viewport_record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(
            viewport_record.children.len(),
            items.len(),
            "窗口仍按物理父子列出自条目"
        );
        for item in &items {
            let record = snapshot_with(&tree, *item, &mut ids, &mut tables);
            assert_eq!(
                record.parent,
                Some(viewport_record.id),
                "挂载项的 a11y 父必须还是物理父（行窗口），不能同时挂到 Table"
            );
        }
        assert_single_parent_per_node(&tree, &mut ids, &mut tables);
    }

    #[test]
    fn a_row_without_a_table_keeps_a_self_consistent_tree() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let list = NodeBuilder::boxed().build(&mut tree, root).expect("list");
        let wrapper = NodeBuilder::boxed()
            .build(&mut tree, list)
            .expect("wrapper");
        let row = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Row),
                ..A11yOverride::default()
            })
            .build(&mut tree, wrapper)
            .expect("row");
        let cells_row = NodeBuilder::boxed()
            .build(&mut tree, row)
            .expect("cells row");
        let cell = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Cell),
                ..A11yOverride::default()
            })
            .build(&mut tree, cells_row)
            .expect("cell");

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let row_record = snapshot_with(&tree, row, &mut ids, &mut tables);
        let cell_record = snapshot_with(&tree, cell, &mut ids, &mut tables);
        assert_eq!(
            row_record.parent,
            Some(ids.stable_of(wrapper).expect("wrapper id")),
            "无 Table/Grid 的 Row 不得被误领养（父 = 物理父）"
        );
        assert_eq!(
            cell_record.parent,
            Some(row_record.id),
            "Cell 的 a11y 父是最近的 Row（没有 Table 也一样）"
        );
        assert_eq!(
            row_record.children,
            vec![
                ids.stable_of(cells_row).expect("cells row id"),
                cell_record.id
            ],
            "Row 的 children 必须列出被领养的 Cell（否则 Cell 无父可达）"
        );
        assert_eq!(row_record.row_index, None, "没有表格就没有行号可言");
        assert_single_parent_per_node(&tree, &mut ids, &mut tables);
    }

    #[test]
    fn a_nested_tree_inside_a_tree_item_indexes_its_own_items() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("outer tree");
        let outer_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                ..A11yOverride::default()
            })
            .build(&mut tree, outer)
            .expect("outer item");
        let inner = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                ..A11yOverride::default()
            })
            .build(&mut tree, outer_item)
            .expect("inner tree");
        let inner_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                ..A11yOverride::default()
            })
            .build(&mut tree, inner)
            .expect("inner item");
        let wrapper = NodeBuilder::boxed()
            .build(&mut tree, inner_item)
            .expect("wrapper");
        let nested_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::TreeItem),
                ..A11yOverride::default()
            })
            .build(&mut tree, wrapper)
            .expect("nested item");

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let outer_record = snapshot_with(&tree, outer, &mut ids, &mut tables);
        let outer_item_record = snapshot_with(&tree, outer_item, &mut ids, &mut tables);
        let inner_record = snapshot_with(&tree, inner, &mut ids, &mut tables);
        let inner_item_record = snapshot_with(&tree, inner_item, &mut ids, &mut tables);
        let nested_record = snapshot_with(&tree, nested_item, &mut ids, &mut tables);
        assert_eq!(
            outer_record.children,
            vec![outer_item_record.id],
            "外层 Tree 只列自己的树项"
        );
        assert_eq!(
            outer_item_record.children,
            vec![inner_record.id],
            "嵌套 Tree 的 a11y 父是最近的 TreeItem（物理父）"
        );
        assert_eq!(
            inner_record.children,
            vec![inner_item_record.id],
            "嵌套 Tree 有自己的索引：只列自己的树项"
        );
        assert_eq!(
            inner_item_record.children,
            vec![
                ids.stable_of(wrapper).expect("wrapper id"),
                nested_record.id
            ],
            "内层树项的 children 必须完整（包裹层 + 被领养的嵌套树项）"
        );
        assert_eq!(nested_record.parent, Some(inner_item_record.id));
        assert_single_parent_per_node(&tree, &mut ids, &mut tables);
    }

    #[test]
    fn nearest_collection_ancestor_finds_the_closest_declared_collection() {
        fn collection(tree: &mut NodeTree, parent: NodeId, role: A11yRole) -> NodeId {
            NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(role),
                    ..A11yOverride::default()
                })
                .build(tree, parent)
                .expect("collection")
        }

        let mut tree = NodeTree::new();
        let root = tree.root();
        let plain = NodeBuilder::boxed().build(&mut tree, root).expect("plain");
        let leaf = NodeBuilder::boxed().build(&mut tree, plain).expect("leaf");
        assert_eq!(
            super::nearest_collection_ancestor(&tree, leaf),
            None,
            "没有集合根 ⇒ None（裸虚拟列表维持既有行为）"
        );

        let table = collection(&mut tree, plain, A11yRole::Table);
        let wrapper = NodeBuilder::boxed()
            .build(&mut tree, table)
            .expect("wrapper");
        let inner = NodeBuilder::boxed()
            .build(&mut tree, wrapper)
            .expect("inner");
        assert_eq!(
            super::nearest_collection_ancestor(&tree, inner),
            Some(table),
            "跳过布局包裹层，返回最近的 Table"
        );

        let grid = collection(&mut tree, inner, A11yRole::Grid);
        let cell = NodeBuilder::boxed().build(&mut tree, grid).expect("cell");
        assert_eq!(
            super::nearest_collection_ancestor(&tree, cell),
            Some(grid),
            "嵌套集合：最近的 Grid 胜出"
        );

        let tree_root = collection(&mut tree, root, A11yRole::Tree);
        let item = NodeBuilder::boxed()
            .build(&mut tree, tree_root)
            .expect("item");
        assert_eq!(
            super::nearest_collection_ancestor(&tree, item),
            Some(tree_root),
            "Tree 同样是集合根"
        );
    }

    fn declare_virtual_window(
        tree: &mut NodeTree,
        node: NodeId,
        count: usize,
        mounted: &[(usize, NodeId)],
    ) {
        let mut slot = crate::interaction::VirtualSlot::new(px(20.0), 0);
        slot.count = count;
        slot.mounted = mounted.to_vec();
        tree.ensure_interaction(node)
            .expect("interaction")
            .virtual_list = Some(slot);
        tree.note_virtual_container(node);
    }

    #[test]
    fn a_plain_virtual_list_keeps_the_list_role() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("viewport");
        let row = NodeBuilder::boxed()
            .build(&mut tree, viewport)
            .expect("row");
        declare_virtual_window(&mut tree, viewport, 10, &[(0, row)]);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(
            record.role,
            A11yRole::List,
            "无集合祖先的虚拟列表容器必须仍是 List"
        );
        assert_eq!(
            crate::a11y::adapter::to_accesskit(&record).role(),
            accesskit::Role::List
        );
    }

    #[test]
    fn an_explicit_container_role_overrides_the_auto_list() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("viewport");
        let row = NodeBuilder::boxed()
            .build(&mut tree, viewport)
            .expect("row");
        declare_virtual_window(&mut tree, viewport, 3, &[(0, row)]);
        tree.set_a11y_patch(
            viewport,
            crate::a11y::A11yPatch {
                role: Some(A11yRole::ListBox),
                size_of_set: Some(3),
                ..crate::a11y::A11yPatch::default()
            },
        );

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(record.role, A11yRole::ListBox);
        let ak = crate::a11y::adapter::to_accesskit(&record);
        assert_eq!(ak.role(), accesskit::Role::ListBox);
        assert_eq!(ak.size_of_set(), Some(3));
    }

    #[test]
    fn a_tree_row_window_is_not_exposed_as_a_list() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let tree_node = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                label: Some(smol_str::SmolStr::new_static("持仓")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("tree");
        let wrapper = NodeBuilder::boxed()
            .build(&mut tree, tree_node)
            .expect("wrapper");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, wrapper)
            .expect("viewport");
        let mut items = Vec::with_capacity(2);
        for _ in 0..2 {
            let item = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::TreeItem),
                    label: Some(smol_str::SmolStr::new_static("BTC")),
                    ..A11yOverride::default()
                })
                .build(&mut tree, viewport)
                .expect("tree item");
            items.push(item);
        }
        declare_virtual_window(&mut tree, viewport, 2, &[(0, items[0]), (1, items[1])]);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let tree_record = snapshot_with(&tree, tree_node, &mut ids, &mut tables);
        let viewport_record = snapshot_with(&tree, viewport, &mut ids, &mut tables);
        assert_eq!(
            viewport_record.role,
            A11yRole::GenericContainer,
            "树的集合行窗口不得暴露成 List（AT 会读成「树里套列表」）"
        );
        assert!(
            viewport_record.children.is_empty(),
            "树项已被领养到 Tree 下，行窗口不得再列出它们"
        );
        for item in items {
            let record = snapshot_with(&tree, item, &mut ids, &mut tables);
            assert_eq!(record.role, A11yRole::TreeItem);
            assert_eq!(record.parent, Some(tree_record.id), "树项的 a11y 父是 Tree");
        }
    }

    #[test]
    fn an_empty_collection_row_window_is_still_suppressed() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let table = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Table),
                label: Some(smol_str::SmolStr::new_static("行情")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("table");
        let viewport = NodeBuilder::boxed()
            .build(&mut tree, table)
            .expect("viewport");
        declare_virtual_window(&mut tree, viewport, 100, &[]);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        assert_eq!(
            snapshot_with(&tree, viewport, &mut ids, &mut tables).role,
            A11yRole::GenericContainer,
            "空行窗口（首帧 / 全未挂载）也按行窗口抑制自动 List"
        );
    }

    #[test]
    fn a_list_box_or_menu_container_suppresses_the_inner_list() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let list_box = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::ListBox),
                label: Some(smol_str::SmolStr::new_static("选择")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("list box");
        let list_viewport = NodeBuilder::boxed()
            .build(&mut tree, list_box)
            .expect("list viewport");
        let option = NodeBuilder::boxed()
            .build(&mut tree, list_viewport)
            .expect("option");
        declare_virtual_window(&mut tree, list_viewport, 2, &[(0, option)]);

        let menu = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Menu),
                label: Some(smol_str::SmolStr::new_static("交易")),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("menu");
        let menu_viewport = NodeBuilder::boxed()
            .build(&mut tree, menu)
            .expect("menu viewport");
        let menu_item = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::MenuItem),
                label: Some(smol_str::SmolStr::new_static("买入")),
                ..A11yOverride::default()
            })
            .build(&mut tree, menu_viewport)
            .expect("menu item");
        declare_virtual_window(&mut tree, menu_viewport, 1, &[(0, menu_item)]);

        let mut ids = A11yIds::new();
        let mut tables = super::CollectionSemanticsCache::default();
        let list_box_record = snapshot_with(&tree, list_box, &mut ids, &mut tables);
        let list_viewport_record = snapshot_with(&tree, list_viewport, &mut ids, &mut tables);
        assert_eq!(list_box_record.role, A11yRole::ListBox);
        assert_eq!(
            list_viewport_record.role,
            A11yRole::GenericContainer,
            "ListBox 包装下的虚拟窗口不得再报 List（否则 AT 读到列表套列表）"
        );
        assert_eq!(
            list_box_record.children,
            vec![list_viewport_record.id],
            "窗口仍是物理子节点，只是语义被透明上提"
        );

        let menu_record = snapshot_with(&tree, menu, &mut ids, &mut tables);
        let menu_viewport_record = snapshot_with(&tree, menu_viewport, &mut ids, &mut tables);
        assert_eq!(menu_record.role, A11yRole::Menu);
        assert_eq!(
            menu_viewport_record.role,
            A11yRole::GenericContainer,
            "Menu 包装下的虚拟窗口不得再报 List"
        );
        assert_eq!(
            snapshot_with(&tree, menu_item, &mut ids, &mut tables).role,
            A11yRole::MenuItem,
            "项角色由行声明决定，不受窗口抑制影响"
        );
    }

    #[test]
    fn orientation_follows_the_patch_first_merge() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let slider = NodeBuilder::boxed()
            .a11y(A11yOverride {
                role: Some(A11yRole::Slider),
                label: Some(smol_str::SmolStr::new_static("色相")),
                orientation: Some(crate::a11y::A11yOrientation::Horizontal),
                ..A11yOverride::default()
            })
            .build(&mut tree, root)
            .expect("slider");

        let mut diagnostics = Vec::new();
        let mut ids = A11yIds::new();
        let static_record = super::node_a11y(
            &tree,
            slider,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("slider record");
        assert_eq!(
            static_record.orientation,
            Some(crate::a11y::A11yOrientation::Horizontal)
        );
        assert_eq!(
            crate::a11y::adapter::to_accesskit(&static_record).orientation(),
            Some(accesskit::Orientation::Horizontal)
        );

        tree.set_a11y_patch(
            slider,
            crate::a11y::A11yPatch {
                orientation: Some(crate::a11y::A11yOrientation::Vertical),
                ..crate::a11y::A11yPatch::default()
            },
        );
        let patch_record = super::node_a11y(
            &tree,
            slider,
            DevicePixelRatio::ONE,
            "",
            &mut ids,
            &mut diagnostics,
        )
        .expect("slider record after patch");
        assert_eq!(
            patch_record.orientation,
            Some(crate::a11y::A11yOrientation::Vertical),
            "动态补丁必须能覆盖静态声明（patch-first）"
        );
        assert_eq!(
            crate::a11y::adapter::to_accesskit(&patch_record).orientation(),
            Some(accesskit::Orientation::Vertical)
        );
    }
}
