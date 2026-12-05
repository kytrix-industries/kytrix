use super::App;
use crate::{
    error::EngineError,
    interaction::{
        ItemAlign, ScrollAxes, ScrollConfig, ScrollHandle, ScrollSlot, VirtualList,
        VirtualListConfig, VirtualListState, VirtualSlot, scroll, virtual_list,
    },
    math::{LogicalPoint, LogicalPx, LogicalSize, px},
    node::{builder::NodeBuilder, dependency::Owner, id::NodeId, tree::NodeTree},
    paint::style::Clip,
    window::WindowId,
};

pub(crate) fn make_virtual_list(
    app: &mut App,
    window: WindowId,
    container: NodeId,
    config: VirtualListConfig,
) -> Result<VirtualList, EngineError> {
    let Some(target) = app.windows.get_mut(&window) else {
        return Err(EngineError::NotVirtualList { node: container });
    };
    let node = target.tree().get(container)?;
    if node.clip() != Clip::Bounds
        || node.style().inner().position != taffy::style::Position::Relative
    {
        return Err(EngineError::NotVirtualList { node: container });
    }
    if let Some(extents) = config.extents.as_deref() {
        validate_extents(extents)?;
    }
    if let Some(width) = config.content_width
        && (!width.is_finite() || width < LogicalPx::ZERO)
    {
        return Err(EngineError::InvalidContentWidth { node: container });
    }
    let viewport = scroll::viewport(target.tree(), container).size;
    let content_width = config.content_width.unwrap_or(viewport.width);
    let Some(slot) = target.tree_mut().ensure_interaction(container) else {
        return Err(EngineError::StaleNode { node: container });
    };
    slot.scroll = Some(ScrollSlot {
        offset: LogicalPoint::ZERO,
        content: LogicalSize::new(content_width, viewport.height),
        axes: if config.content_width.is_some() {
            ScrollAxes::Both
        } else {
            ScrollAxes::Vertical
        },
        line_height: ScrollConfig::default().line_height,
    });
    let mut virtual_slot = VirtualSlot::new(config.extent.max(px(1.0)), config.overscan);
    virtual_slot.content_width = config.content_width;
    if let Some(extents) = config.extents {
        virtual_slot.set_extents(extents);
    }
    slot.virtual_list = Some(virtual_slot);
    target.tree_mut().note_virtual_container(container);
    Ok(VirtualList::new(window, container))
}

pub(crate) fn set_virtual_items(
    app: &mut App,
    list: &VirtualList,
    count: usize,
    build: impl FnMut(usize) -> NodeBuilder + 'static,
) -> Result<(), EngineError> {
    set_virtual_items_with_keys(app, list, count, None, build)
}

pub(crate) fn set_virtual_items_keyed(
    app: &mut App,
    list: &VirtualList,
    count: usize,
    key: impl Fn(usize) -> u64,
    build: impl FnMut(usize) -> NodeBuilder + 'static,
) -> Result<(), EngineError> {
    let keys: Vec<u64> = (0..count).map(key).collect();
    set_virtual_items_with_keys(app, list, count, Some(keys), build)
}

fn set_virtual_items_with_keys(
    app: &mut App,
    list: &VirtualList,
    count: usize,
    keys: Option<Vec<u64>>,
    build: impl FnMut(usize) -> NodeBuilder + 'static,
) -> Result<(), EngineError> {
    app.batch(|app| set_virtual_items_inner(app, list, count, keys, build))
}

fn set_virtual_items_inner(
    app: &mut App,
    list: &VirtualList,
    count: usize,
    keys: Option<Vec<u64>>,
    build: impl FnMut(usize) -> NodeBuilder + 'static,
) -> Result<(), EngineError> {
    let window = list.window();
    let node = list.node();
    let new_keys: Vec<u64> = keys.unwrap_or_else(|| (0..count as u64).collect());
    let Some(target) = app.windows.get(&window) else {
        return Ok(());
    };
    let Some(slot) = target.tree().virtual_slot(node) else {
        return Err(EngineError::NotVirtualList { node });
    };
    let old_count = slot.count;
    let old_mounted = slot.mounted.clone();
    let old_keys: Vec<u64> = target.tree().virtual_keys(node).map_or_else(
        || (0..old_count as u64).collect(),
        |stored| {
            if stored.len() == old_count {
                stored.to_vec()
            } else {
                (0..old_count as u64).collect()
            }
        },
    );
    let Some(scroll_slot) = target.tree().scroll_slot(node) else {
        return Err(EngineError::NotVirtualList { node });
    };
    let viewport = scroll::viewport(target.tree(), node).size;
    let content_width = slot.content_width.unwrap_or(viewport.width);
    let anchor = virtual_list::offset_anchor(slot, scroll_slot.offset.y);
    let current_offset = scroll_slot.offset;
    let anchor_key = old_keys.get(anchor.0).copied();
    if count == old_count && old_keys == new_keys {
        if let Some(target) = app.windows.get_mut(&window) {
            let tree = target.tree_mut();
            tree.mark_a11y(node);
            if let Some(slot) = tree.virtual_slot_mut(node) {
                slot.builder = Some(Box::new(build));
            }
        }
        app.rewindow_virtual(window, node);
        return Ok(());
    }
    let mut by_key: ahash::HashMap<u64, Vec<usize>> = ahash::HashMap::default();
    for (position, (index, _)) in old_mounted.iter().enumerate() {
        if let Some(key) = old_keys.get(*index) {
            by_key.entry(*key).or_default().push(position);
        }
    }
    let mut kept: Vec<(usize, NodeId)> = Vec::with_capacity(old_mounted.len().min(count));
    let mut used = vec![false; old_mounted.len()];
    for (index, key) in new_keys.iter().enumerate() {
        let Some(candidates) = by_key.get_mut(key) else {
            continue;
        };
        let Some(position) = candidates.pop() else {
            continue;
        };
        used[position] = true;
        kept.push((index, old_mounted[position].1));
    }
    let removed_rows: Vec<NodeId> = old_mounted
        .iter()
        .zip(used.iter())
        .filter_map(|((_, row), used)| (!used).then_some(*row))
        .collect();
    let mounted_changed = kept.len() != old_mounted.len()
        || kept
            .iter()
            .zip(old_mounted.iter())
            .any(|(left, right)| left.0 != right.0);
    let keys_changed = old_keys != new_keys;
    let count_changed = count != old_count;
    let old_extents: Option<Vec<LogicalPx>> = slot
        .extents
        .as_deref()
        .filter(|extents| extents.len() == old_count)
        .map(|extents| extents.to_vec());
    let mapped_extents: Option<Vec<LogicalPx>> = old_extents.as_ref().and_then(|extents| {
        let mut old_index_by_key: ahash::HashMap<u64, Vec<usize>> = ahash::HashMap::default();
        for (index, key) in old_keys.iter().enumerate() {
            old_index_by_key.entry(*key).or_default().push(index);
        }
        let mut mapped = Vec::with_capacity(count);
        for key in &new_keys {
            let index = old_index_by_key.get_mut(key)?.pop()?;
            mapped.push(extents[index]);
        }
        Some(mapped)
    });
    let (target_offset, content, extents_dropped) = {
        let Some(target) = app.windows.get_mut(&window) else {
            return Ok(());
        };
        let Some(slot) = target.tree_mut().virtual_slot_mut(node) else {
            return Err(EngineError::NotVirtualList { node });
        };
        let mut extents_dropped = false;
        if slot
            .extents
            .as_deref()
            .is_some_and(|extents| extents.len() != count)
        {
            slot.clear_extents();
            extents_dropped = true;
        }
        slot.count = count;
        slot.builder = Some(Box::new(build));
        kept.sort_unstable_by_key(|(index, _)| *index);
        slot.mounted = kept;
        if !extents_dropped
            && keys_changed
            && let Some(extents) = mapped_extents
        {
            slot.set_extents(extents.into_boxed_slice());
        }
        let content = virtual_list::content_height(slot);
        let anchored_index = anchor_key
            .and_then(|key| new_keys.iter().position(|candidate| *candidate == key))
            .unwrap_or_else(|| anchor.0.min(count.saturating_sub(1)));
        let target_offset = if count > 0 {
            let max = (content - viewport.height).max(LogicalPx::ZERO);
            scroll::clamp(
                virtual_list::offset_for_anchor(slot, anchored_index, anchor.1),
                max,
            )
        } else {
            LogicalPx::ZERO
        };
        (target_offset, content, extents_dropped)
    };
    {
        let Some(target) = app.windows.get_mut(&window) else {
            return Ok(());
        };
        let tree = target.tree_mut();
        tree.set_virtual_keys(node, new_keys);
        tree.mark_a11y(node);
        if count_changed
            && let Some(root) = crate::a11y::tree::nearest_collection_ancestor(tree, node)
        {
            tree.mark_subtree_a11y(root);
        }
        if let Some(scroll) = tree.scroll_slot_mut(node) {
            scroll.content = LogicalSize::new(content_width, content);
        }
    }
    if !removed_rows.is_empty() {
        let mut removed: ahash::HashSet<NodeId> = ahash::HashSet::default();
        if let Some(target) = app.windows.get_mut(&window) {
            for row in removed_rows {
                target.tree().for_each_subtree(row, |id| {
                    removed.insert(id);
                });
                if let Ok(detached) = target.tree_mut().remove(row) {
                    for (removed_node, channel, deps) in detached {
                        for signal in deps {
                            app.graph.detach(
                                signal,
                                Owner {
                                    window,
                                    node: removed_node,
                                    channel,
                                },
                            );
                        }
                    }
                }
            }
            reorder_virtual_rows(target.tree_mut(), node);
        }
        let _ = super::window_set::cleanup_removed_subtree(app, window, &removed);
    }
    if target_offset != current_offset.y {
        app.scroll_to(
            &ScrollHandle::new(window, node),
            LogicalPoint::new(current_offset.x, target_offset),
        )?;
    }
    app.rewindow_virtual(window, node);
    if extents_dropped || mounted_changed {
        reposition_mounted_rows(app, window, node);
    }
    if count_changed || keys_changed || mounted_changed || target_offset != current_offset.y {
        app.wake();
    }
    Ok(())
}

fn reorder_virtual_rows(tree: &mut NodeTree, node: NodeId) {
    let Some(slot) = tree.virtual_slot(node) else {
        return;
    };
    let desired: Vec<NodeId> = slot.mounted.iter().map(|(_, row)| *row).collect();
    let current: Vec<NodeId> = tree.children_ids(node).collect();
    if desired == current || desired.len() != current.len() {
        return;
    }
    if current.iter().all(|row| desired.contains(row)) {
        let _ = tree.reorder_children(node, &desired);
    }
}

#[must_use]
pub(crate) fn virtual_list_state(app: &App, list: &VirtualList) -> Option<VirtualListState> {
    let target = app.windows.get(&list.window())?;
    let node = list.node();
    let slot = target.tree().virtual_slot(node)?;
    let scroll = target.tree().scroll_slot(node)?;
    let viewport = scroll::viewport(target.tree(), node).size;
    let range = virtual_list::visible_window(slot, scroll.offset.y, viewport.height);
    Some(VirtualListState {
        count: slot.count,
        first: range.start,
        last: range.end,
        mounted: slot.mounted.len(),
        offset: scroll.offset,
        viewport,
    })
}

#[must_use]
pub(crate) fn virtual_row_index(app: &App, list: &VirtualList, row: NodeId) -> Option<usize> {
    let target = app.windows.get(&list.window())?;
    let slot = target.tree().virtual_slot(list.node())?;
    slot.mounted
        .iter()
        .find(|(_, mounted)| *mounted == row)
        .map(|(index, _)| *index)
}

pub(crate) fn rewindow_virtuals(app: &mut App, window: WindowId) {
    let containers: Vec<NodeId> = app.windows.get(&window).map_or_else(Vec::new, |target| {
        target.tree().virtual_containers().to_vec()
    });
    for node in containers {
        app.rewindow_virtual(window, node);
    }
}

pub(crate) fn rewindow_virtual(app: &mut App, window: WindowId, node: NodeId) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    let Some((range, content, content_width, mounted)) =
        target.tree().virtual_slot(node).and_then(|slot| {
            let scroll = target.tree().scroll_slot(node)?;
            let viewport = scroll::viewport(target.tree(), node).size;
            Some((
                virtual_list::visible_window(slot, scroll.offset.y, viewport.height),
                virtual_list::content_height(slot),
                slot.content_width.unwrap_or(viewport.width),
                slot.mounted.clone(),
            ))
        })
    else {
        return;
    };
    #[cfg(any(test, feature = "test-support"))]
    target.tree_mut().note_virtual_rewindow();
    let first_inside = mounted.partition_point(|(index, _)| *index < range.start);
    let last_inside = mounted.partition_point(|(index, _)| *index < range.end);
    let mut missing: Vec<(usize, LogicalPx, LogicalPx)> = Vec::with_capacity(range.len());
    if let Some(slot) = target.tree().virtual_slot(node) {
        let mut cursor = first_inside;
        for index in range {
            while cursor < last_inside && mounted[cursor].0 < index {
                cursor += 1;
            }
            if cursor < last_inside && mounted[cursor].0 == index {
                cursor += 1;
                continue;
            }
            let (top, height) = virtual_list::row_top_height(slot, index);
            missing.push((index, top, height));
        }
    }
    let mut stale: Vec<(usize, NodeId)> = Vec::with_capacity(mounted.len());
    stale.extend_from_slice(&mounted[..first_inside]);
    stale.extend_from_slice(&mounted[last_inside..]);
    let mut changed = false;
    let mut removed: ahash::HashSet<NodeId> = ahash::HashSet::default();
    for (_, row) in &stale {
        let mut ids: Vec<NodeId> = Vec::new();
        target.tree().for_each_subtree(*row, |id| ids.push(id));
        if let Ok(detached) = target.tree_mut().remove(*row) {
            for (removed_node, channel, deps) in detached {
                for signal in deps {
                    app.graph.detach(
                        signal,
                        Owner {
                            window,
                            node: removed_node,
                            channel,
                        },
                    );
                }
            }
            removed.extend(ids);
            changed = true;
        }
    }
    if let Some(slot) = target.tree_mut().virtual_slot_mut(node) {
        slot.mounted = mounted[first_inside..last_inside].to_vec();
    }
    for (index, top, height) in missing {
        let Some(mut builder) = target
            .tree_mut()
            .virtual_slot_mut(node)
            .and_then(|slot| slot.builder.take())
        else {
            break;
        };
        let built = builder(index).build(target.tree_mut(), node);
        if let Some(slot) = target.tree_mut().virtual_slot_mut(node) {
            slot.builder = Some(builder);
        }
        let Ok(row) = built else {
            break;
        };
        target.tree_mut().set_virtual_row(row, top, height);
        if let Some(slot) = target.tree_mut().virtual_slot_mut(node) {
            slot.mounted.push((index, row));
        }
        changed = true;
    }
    if let Some(slot) = target.tree_mut().scroll_slot_mut(node) {
        slot.content = LogicalSize::new(content_width, content);
    }
    let mut moved = false;
    let rows: Vec<(NodeId, LogicalPx, LogicalPx)> = target
        .tree()
        .virtual_slot(node)
        .map(|slot| {
            slot.mounted
                .iter()
                .map(|&(index, row)| {
                    let (top, height) = virtual_list::row_top_height(slot, index);
                    (row, top, height)
                })
                .collect()
        })
        .unwrap_or_default();
    for (row, top, height) in rows {
        if row_matches(target.tree(), row, top, height) {
            continue;
        }
        target.tree_mut().set_virtual_row(row, top, height);
        moved = true;
    }
    changed |= moved;
    if changed {
        if let Some(slot) = target.tree_mut().virtual_slot_mut(node) {
            slot.mounted.sort_unstable_by_key(|(index, _)| *index);
        }
        reorder_virtual_rows(target.tree_mut(), node);
        target.tree_mut().mark_structure(node);
        app.wake();
    }
    if !removed.is_empty() {
        let _ = super::window_set::cleanup_removed_subtree(app, window, &removed);
    }
}

pub(crate) fn set_virtual_extents(
    app: &mut App,
    list: &VirtualList,
    extents: &[LogicalPx],
) -> Result<(), EngineError> {
    let window = list.window();
    let node = list.node();
    let Some(target) = app.windows.get(&window) else {
        return Err(EngineError::NotVirtualList { node });
    };
    let Some(slot) = target.tree().virtual_slot(node) else {
        return Err(EngineError::NotVirtualList { node });
    };
    if extents.len() != slot.count {
        return Err(EngineError::VirtualListExtents {
            expected: slot.count,
            actual: extents.len(),
        });
    }
    validate_extents(extents)?;
    if slot.extents.as_deref() == Some(extents) {
        return Ok(());
    }
    app.batch(|app| apply_virtual_extents(app, window, node, extents))
}

fn apply_virtual_extents(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    extents: &[LogicalPx],
) -> Result<(), EngineError> {
    let Some((anchor, current_offset, viewport, content_width)) =
        app.windows.get(&window).and_then(|target| {
            let slot = target.tree().virtual_slot(node)?;
            let scroll = target.tree().scroll_slot(node)?;
            let viewport = scroll::viewport(target.tree(), node).size;
            Some((
                virtual_list::offset_anchor(slot, scroll.offset.y),
                scroll.offset,
                viewport,
                slot.content_width.unwrap_or(viewport.width),
            ))
        })
    else {
        return Err(EngineError::NotVirtualList { node });
    };
    let (target_offset, offset_changed) = {
        let Some(target) = app.windows.get_mut(&window) else {
            return Err(EngineError::NotVirtualList { node });
        };
        let Some(slot) = target.tree_mut().virtual_slot_mut(node) else {
            return Err(EngineError::NotVirtualList { node });
        };
        slot.set_extents(extents.to_vec().into_boxed_slice());
        let content = virtual_list::content_height(slot);
        let max = (content - viewport.height).max(LogicalPx::ZERO);
        let target_offset = scroll::clamp(
            virtual_list::offset_for_anchor(slot, anchor.0, anchor.1),
            max,
        );
        if let Some(scroll) = target.tree_mut().scroll_slot_mut(node) {
            scroll.content = LogicalSize::new(content_width, content);
        }
        (target_offset, target_offset != current_offset.y)
    };
    if offset_changed {
        app.scroll_to(
            &ScrollHandle::new(window, node),
            LogicalPoint::new(current_offset.x, target_offset),
        )?;
    }
    app.rewindow_virtual(window, node);
    reposition_mounted_rows(app, window, node);
    Ok(())
}

fn reposition_mounted_rows(app: &mut App, window: WindowId, node: NodeId) {
    let rows: Vec<(NodeId, LogicalPx, LogicalPx)> = {
        let Some(target) = app.windows.get(&window) else {
            return;
        };
        let Some(slot) = target.tree().virtual_slot(node) else {
            return;
        };
        slot.mounted
            .iter()
            .map(|&(index, row)| {
                let (top, height) = virtual_list::row_top_height(slot, index);
                (row, top, height)
            })
            .collect()
    };
    let mut moved = false;
    if let Some(target) = app.windows.get_mut(&window) {
        for (row, top, height) in rows {
            if row_matches(target.tree(), row, top, height) {
                continue;
            }
            target.tree_mut().set_virtual_row(row, top, height);
            moved = true;
        }
    }
    if moved {
        app.wake();
    }
}

pub(crate) fn scroll_to_item(
    app: &mut App,
    list: &VirtualList,
    index: usize,
    align: ItemAlign,
) -> Result<(), EngineError> {
    let window = list.window();
    let node = list.node();
    let Some(target) = app.windows.get(&window) else {
        return Err(EngineError::NotVirtualList { node });
    };
    let Some(slot) = target.tree().virtual_slot(node) else {
        return Err(EngineError::NotVirtualList { node });
    };
    if index >= slot.count {
        return Err(EngineError::VirtualListExtents {
            expected: slot.count,
            actual: index + 1,
        });
    }
    let Some(scroll) = target.tree().scroll_slot(node) else {
        return Err(EngineError::NotVirtualList { node });
    };
    let viewport = scroll::viewport(target.tree(), node).size;
    let current = scroll.offset.y;
    let (top, height) = virtual_list::row_top_height(slot, index);
    let content = virtual_list::content_height(slot);
    let proposed = match align {
        ItemAlign::Start => top,
        ItemAlign::Center => top + height / 2.0 - viewport.height / 2.0,
        ItemAlign::End => top + height - viewport.height,
        ItemAlign::Nearest => {
            if top >= current && top + height <= current + viewport.height {
                current
            } else if top < current {
                top
            } else {
                top + height - viewport.height
            }
        }
    };
    let max = (content - viewport.height).max(LogicalPx::ZERO);
    let target_offset = scroll::clamp(proposed, max);
    if target_offset == current {
        return Ok(());
    }
    app.batch(|app| {
        app.scroll_to(
            &ScrollHandle::new(window, node),
            LogicalPoint::new(scroll.offset.x, target_offset),
        )?;
        app.rewindow_virtual(window, node);
        Ok(())
    })
}

fn validate_extents(extents: &[LogicalPx]) -> Result<(), EngineError> {
    let mut total = LogicalPx::ZERO;
    for (index, value) in extents.iter().copied().enumerate() {
        if !value.is_finite() || value < LogicalPx::ZERO {
            return Err(EngineError::InvalidVirtualExtent { index, value });
        }
        total += value;
        if !total.is_finite() {
            return Err(EngineError::InvalidVirtualExtent { index, value });
        }
    }
    Ok(())
}

fn row_matches(tree: &NodeTree, row: NodeId, top: LogicalPx, height: LogicalPx) -> bool {
    tree.get(row).is_ok_and(|node| {
        let style = node.style().inner();
        style.position == taffy::style::Position::Absolute
            && style.inset.top == taffy::style::LengthPercentageAuto::length(top.value())
            && style.size.height == taffy::style::Dimension::length(height.value())
    })
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::{
        event::{InputEvent, Modifiers, ScrollPhase, ScrollUnit},
        math::{DeviceRect, LogicalPoint, LogicalPx, LogicalRect, dp},
        paint::style_builder::StyleBuilder,
        window::WindowOptions,
    };

    type Fixture = (tokio::runtime::Runtime, App, WindowId, NodeId, VirtualList);

    fn frame(app: &mut App, window: WindowId) {
        let _ = app.frame(window).expect("window exists").expect("frame");
    }

    fn app_with_container() -> (tokio::runtime::Runtime, App, WindowId, NodeId) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: "e3".into(),
            size: LogicalSize::new(px(400.0), px(300.0)),
            ..WindowOptions::default()
        });
        let mut style = StyleBuilder::new()
            .size(px(200.0), px(100.0))
            .relative()
            .build();
        style.clip = Clip::Bounds;
        let tree = app.window_mut(window).expect("window").tree_mut();
        let root = tree.root();
        let container = NodeBuilder::boxed()
            .style(style)
            .build(tree, root)
            .expect("mount");
        frame(&mut app, window);
        (runtime, app, window, container)
    }

    fn fixture(extent: LogicalPx, overscan: usize, extents: Option<Vec<LogicalPx>>) -> Fixture {
        fixture_with_width(extent, overscan, extents, None)
    }

    fn fixture_with_width(
        extent: LogicalPx,
        overscan: usize,
        extents: Option<Vec<LogicalPx>>,
        content_width: Option<LogicalPx>,
    ) -> Fixture {
        let (runtime, mut app, window, container) = app_with_container();
        let list = app
            .make_virtual_list(
                window,
                container,
                VirtualListConfig {
                    extent,
                    extents: extents.map(Vec::into_boxed_slice),
                    overscan,
                    content_width,
                },
            )
            .expect("virtual list");
        (runtime, app, window, container, list)
    }

    fn set_items(app: &mut App, list: &VirtualList, count: usize) {
        app.set_virtual_items(list, count, |index| {
            NodeBuilder::boxed().id(format!("row{index}"))
        })
        .expect("items");
    }

    fn scroll_offset(app: &App, window: WindowId, container: NodeId) -> LogicalPx {
        app.scroll_state(&app.scroll_handle(window, container).expect("scroll handle"))
            .expect("scroll state")
            .offset
            .y
    }

    #[test]
    fn content_width_none_keeps_the_vertical_single_axis() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 10);
        frame(&mut app, window);

        let state = app
            .scroll_state(&app.scroll_handle(window, container).expect("handle"))
            .expect("state");
        assert_eq!(state.axes, ScrollAxes::Vertical);
        assert_eq!(state.viewport.width, px(200.0));
        assert_eq!(
            state.content.width, state.viewport.width,
            "None：横向内容宽仍是视口宽（与 HEAD 一致）"
        );
    }

    #[test]
    fn content_width_some_enables_both_axes_and_survives_rewindow_and_extents() {
        let (_rt, mut app, window, container, list) =
            fixture_with_width(px(25.0), 0, None, Some(px(300.0)));
        set_items(&mut app, &list, 10);
        frame(&mut app, window);
        let handle = app.scroll_handle(window, container).expect("handle");
        let state = app.scroll_state(&handle).expect("state");
        assert_eq!(state.axes, ScrollAxes::Both);
        assert_eq!(state.content.width, px(300.0), "Some：横向内容宽 = 传入值");

        app.scroll_to(&handle, LogicalPoint::new(px(50.0), px(100.0)))
            .expect("scroll");
        frame(&mut app, window);
        assert_eq!(
            app.scroll_state(&handle).expect("state").offset,
            LogicalPoint::new(px(50.0), px(100.0))
        );

        app.set_virtual_extents(&list, &[px(30.0); 10])
            .expect("extents");
        frame(&mut app, window);
        let state = app.scroll_state(&handle).expect("state");
        assert_eq!(
            state.content.width,
            px(300.0),
            "extents 重写 content 后不得清零横向内容宽"
        );
        assert_eq!(state.axes, ScrollAxes::Both);
        assert_eq!(state.offset.x, px(50.0), "锚点滚动不得重置横向偏移");

        set_items(&mut app, &list, 12);
        frame(&mut app, window);
        let state = app.scroll_state(&handle).expect("state");
        assert_eq!(state.content.width, px(300.0), "rewindow 后横向内容宽保持");
        assert_eq!(state.offset.x, px(50.0), "rewindow 后横向偏移保持");
    }

    #[test]
    fn invalid_content_width_is_rejected_before_writing_any_slot() {
        let (_runtime, mut app, window, container) = app_with_container();
        for width in [px(f32::NAN), px(-1.0), px(f32::INFINITY)] {
            match app.make_virtual_list(
                window,
                container,
                VirtualListConfig {
                    extent: px(25.0),
                    extents: None,
                    overscan: 0,
                    content_width: Some(width),
                },
            ) {
                Err(EngineError::InvalidContentWidth { node }) => assert_eq!(node, container),
                other => {
                    panic!("非法 content_width {width:?} 必须是 InvalidContentWidth：{other:?}")
                }
            }
            let tree = app.window(window).expect("window").tree();
            assert!(
                tree.scroll_slot(container).is_none(),
                "失败入口不得写滚动槽"
            );
            assert!(
                tree.virtual_slot(container).is_none(),
                "失败入口不得写虚拟槽"
            );
        }

        app.make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: Some(px(0.0)),
            },
        )
        .expect("0 是合法内容宽");
        let handle = app.scroll_handle(window, container).expect("handle");
        let state = app.scroll_state(&handle).expect("state");
        assert_eq!(state.axes, ScrollAxes::Both);
        assert_eq!(state.content.width, px(0.0), "合法 0 原样写入内容宽");
    }

    #[test]
    fn scroll_to_item_keeps_the_horizontal_offset() {
        let (_rt, mut app, window, container, list) =
            fixture_with_width(px(20.0), 0, None, Some(px(300.0)));
        set_items(&mut app, &list, 100);
        frame(&mut app, window);
        let handle = app.scroll_handle(window, container).expect("handle");
        app.scroll_to(&handle, LogicalPoint::new(px(50.0), px(0.0)))
            .expect("横向滚动");
        frame(&mut app, window);

        app.scroll_to_item(&list, 10, ItemAlign::Start)
            .expect("scroll to item");
        let state = app.scroll_state(&handle).expect("state");
        assert_eq!(
            state.offset,
            LogicalPoint::new(px(50.0), px(200.0)),
            "纵向锚点不得重置横向偏移"
        );

        frame(&mut app, window);
        assert_eq!(
            app.scroll_state(&handle).expect("state").offset.x,
            px(50.0),
            "帧后横向偏移保持"
        );
    }

    fn content_height(app: &App, window: WindowId, container: NodeId) -> LogicalPx {
        app.scroll_state(&app.scroll_handle(window, container).expect("scroll handle"))
            .expect("scroll state")
            .content
            .height
    }

    fn mounted_rows(app: &App, window: WindowId, list: &VirtualList) -> Vec<(usize, NodeId)> {
        app.window(window)
            .expect("window")
            .tree()
            .virtual_slot(list.node())
            .expect("virtual slot")
            .mounted
            .clone()
    }

    fn row_bounds(app: &App, window: WindowId, container: NodeId, row: NodeId) -> LogicalRect {
        let tree = app.window(window).expect("window").tree();
        let origin = tree
            .get(container)
            .expect("container")
            .layout()
            .bounds
            .origin;
        let bounds = tree.get(row).expect("row").layout().bounds;
        LogicalRect::new(
            bounds.origin.x - origin.x,
            bounds.origin.y - origin.y,
            bounds.size.width,
            bounds.size.height,
        )
    }

    #[test]
    fn variable_extents_position_rows_by_the_prefix() {
        let (_rt, mut app, window, container, list) = fixture(px(100.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);

        let mut extents = vec![px(100.0_f32); 100];
        extents[..4].copy_from_slice(&[px(30.0), px(40.0), px(50.0), px(60.0)]);
        app.set_virtual_extents(&list, &extents).expect("extents");
        frame(&mut app, window);

        let prefix = [0.0_f32, 30.0, 70.0, 120.0];
        let mounted = mounted_rows(&app, window, &list);
        assert_eq!(
            mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 1, 2],
            "视口 100：30 + 40 + 50 铺满"
        );
        for (index, row) in mounted {
            let bounds = row_bounds(&app, window, container, row);
            assert_eq!(bounds.origin.y, px(prefix[index]), "row {index} top");
            assert_eq!(bounds.size.height, extents[index], "row {index} height");
        }
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!((state.first, state.last), (0, 3));
        assert_eq!(
            content_height(&app, window, container),
            px(extents.iter().map(|extent| extent.value()).sum::<f32>())
        );

        app.scroll_to_item(&list, 3, ItemAlign::Start)
            .expect("start");
        assert_eq!(scroll_offset(&app, window, container), px(120.0));
        app.scroll_to_item(&list, 3, ItemAlign::End).expect("end");
        assert_eq!(scroll_offset(&app, window, container), px(80.0));
        app.scroll_to_item(&list, 3, ItemAlign::Center)
            .expect("center");
        assert_eq!(scroll_offset(&app, window, container), px(100.0));
    }

    #[test]
    fn replacing_extents_preserves_the_visible_anchor() {
        let (_rt, mut app, window, container, list) = fixture(px(100.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);
        let handle = app.scroll_handle(window, container).expect("handle");
        app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(150.0)))
            .expect("scroll");
        frame(&mut app, window);
        let before = app.virtual_list_state(&list).expect("state");
        assert_eq!(before.first, 1);
        let inner_before = before.offset.y - 100.0;
        assert_eq!(inner_before, px(50.0));

        let mut extents = vec![px(100.0_f32); 100];
        extents[0] = px(200.0);
        let requests = app.frame_requests();
        app.set_virtual_extents(&list, &extents).expect("extents");
        assert_eq!(
            app.frame_requests() - requests,
            1,
            "一次 extents 替换 ⇒ 恰好一次唤醒（I3）"
        );
        frame(&mut app, window);

        let after = app.virtual_list_state(&list).expect("state");
        assert_eq!(after.offset.y, px(250.0), "prefix'[1] + 50");
        assert_eq!(after.first, 1, "首个可见 index 不变");
        assert_eq!(after.offset.y - 200.0, inner_before, "行内偏移不变");
        let prefix = [0.0_f32, 200.0, 300.0, 400.0];
        let mounted = mounted_rows(&app, window, &list);
        assert_eq!(
            mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![1, 2],
            "250..350 覆盖第 1、2 行"
        );
        for (index, row) in mounted {
            assert_eq!(
                row_bounds(&app, window, container, row).origin.y,
                px(prefix[index]),
                "row {index} 已按新 prefix 重排"
            );
        }
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn replacing_extents_paints_one_partial_frame() {
        let (_rt, mut app, window, _container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);
        let mut extents = vec![px(25.0_f32); 100];
        extents[0] = px(50.0);
        app.set_virtual_extents(&list, &extents).expect("extents");
        frame(&mut app, window);
        let record = app
            .window(window)
            .expect("window")
            .record()
            .expect("extents 替换必须提交一帧");
        assert!(record.repainted, "必要条件必须重绘");
        assert!(!record.damage_full, "只重画可见行/视口，不退化为整帧");
        let outcome = app.frame(window).expect("window").expect("frame");
        assert_eq!(outcome, crate::window::FrameOutcome::Idle);
    }

    #[test]
    fn scroll_to_item_follows_the_four_alignments() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);

        app.scroll_to_item(&list, 10, ItemAlign::Start)
            .expect("start");
        assert_eq!(scroll_offset(&app, window, container), px(200.0));
        app.scroll_to_item(&list, 10, ItemAlign::Center)
            .expect("center");
        assert_eq!(scroll_offset(&app, window, container), px(160.0));
        app.scroll_to_item(&list, 10, ItemAlign::End).expect("end");
        assert_eq!(scroll_offset(&app, window, container), px(120.0));

        let requests = app.frame_requests();
        app.scroll_to_item(&list, 10, ItemAlign::Nearest)
            .expect("nearest");
        assert_eq!(scroll_offset(&app, window, container), px(120.0));
        assert_eq!(app.frame_requests(), requests, "已可见 ⇒ 无帧");
        app.scroll_to(
            &app.scroll_handle(window, container).expect("handle"),
            LogicalPoint::new(px(0.0), px(130.0)),
        )
        .expect("scroll");
        app.scroll_to_item(&list, 0, ItemAlign::Nearest)
            .expect("nearest up");
        assert_eq!(scroll_offset(&app, window, container), px(0.0));
        app.scroll_to_item(&list, 99, ItemAlign::Nearest)
            .expect("nearest down");
        assert_eq!(scroll_offset(&app, window, container), px(1_900.0));
        app.scroll_to_item(&list, 99, ItemAlign::End).expect("end");
        assert_eq!(scroll_offset(&app, window, container), px(1_900.0));
    }

    #[test]
    fn an_identical_extents_replacement_never_requests_a_frame() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);
        let extents = vec![px(25.0_f32); 100];
        let requests = app.frame_requests();
        app.set_virtual_extents(&list, &extents).expect("extents");
        assert_eq!(
            app.frame_requests(),
            requests,
            "与单一 extent 等价 ⇒ 可见内容未变"
        );
        app.set_virtual_extents(&list, &extents).expect("extents");
        assert_eq!(app.frame_requests(), requests, "同值替换是 no-op");
        assert_eq!(content_height(&app, window, container), px(2_500.0));
    }

    #[test]
    fn offscreen_extents_changes_do_not_force_a_frame() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 100);
        frame(&mut app, window);
        let mut extents = vec![px(25.0_f32); 100];
        extents[99] = px(100.0);
        let requests = app.frame_requests();
        app.set_virtual_extents(&list, &extents).expect("extents");
        assert_eq!(app.frame_requests(), requests, "可见行未移动 ⇒ 不请求帧");
        assert_eq!(content_height(&app, window, container), px(2_575.0));
    }

    #[test]
    fn extents_and_item_index_errors_are_typed() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 10);
        frame(&mut app, window);

        match app.set_virtual_extents(&list, &[px(25.0); 9]) {
            Err(EngineError::VirtualListExtents {
                expected: 10,
                actual: 9,
            }) => {}
            other => panic!("长度不符必须是 VirtualListExtents：{other:?}"),
        }
        match app.set_virtual_extents(&list, &[]) {
            Err(EngineError::VirtualListExtents {
                expected: 10,
                actual: 0,
            }) => {}
            other => panic!("空 extents 但 count > 0 必须是 VirtualListExtents：{other:?}"),
        }
        let mut nan = vec![px(25.0_f32); 10];
        nan[3] = px(f32::NAN);
        match app.set_virtual_extents(&list, &nan) {
            Err(EngineError::InvalidVirtualExtent { index: 3, value }) => {
                assert!(value.value().is_nan());
            }
            other => panic!("NaN 必须是 InvalidVirtualExtent：{other:?}"),
        }
        let mut negative = vec![px(25.0_f32); 10];
        negative[0] = px(-1.0);
        match app.set_virtual_extents(&list, &negative) {
            Err(EngineError::InvalidVirtualExtent { index: 0, value }) => {
                assert_eq!(value, px(-1.0));
            }
            other => panic!("负值必须是 InvalidVirtualExtent：{other:?}"),
        }
        match app.set_virtual_extents(&list, &[px(f32::INFINITY); 10]) {
            Err(EngineError::InvalidVirtualExtent { index: 0, .. }) => {}
            other => panic!("非有限值必须是 InvalidVirtualExtent：{other:?}"),
        }
        match app.scroll_to_item(&list, 10, ItemAlign::Start) {
            Err(EngineError::VirtualListExtents {
                expected: 10,
                actual: 11,
            }) => {}
            other => panic!("index 越界必须是 VirtualListExtents：{other:?}"),
        }
        app.set_virtual_extents(&list, &[px(0.0); 10])
            .expect("zero heights");
        frame(&mut app, window);
        assert_eq!(content_height(&app, window, container), px(0.0));
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!((state.first, state.last, state.mounted), (0, 0, 0));

        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .remove(container)
            .expect("remove");
        match app.set_virtual_extents(&list, &[px(25.0); 10]) {
            Err(EngineError::NotVirtualList { node }) => assert_eq!(node, container),
            other => panic!("失效 list 必须是 NotVirtualList：{other:?}"),
        }
        match app.scroll_to_item(&list, 0, ItemAlign::Start) {
            Err(EngineError::NotVirtualList { node }) => assert_eq!(node, container),
            other => panic!("失效 list 必须是 NotVirtualList：{other:?}"),
        }
    }

    #[test]
    fn zero_heights_then_real_heights_keep_the_visible_anchor_at_the_top() {
        let (_rt, mut app, window, container, list) = fixture(px(100.0), 0, None);
        set_items(&mut app, &list, 10);
        frame(&mut app, window);
        app.set_virtual_extents(&list, &[px(0.0); 10])
            .expect("zero heights");
        frame(&mut app, window);
        assert_eq!(content_height(&app, window, container), px(0.0));
        let folded = app.virtual_list_state(&list).expect("state");
        assert_eq!(
            (folded.offset.y, folded.first, folded.mounted),
            (px(0.0), 0, 0),
            "零内容：无可见行、偏移 0"
        );

        app.set_virtual_extents(&list, &[px(100.0); 10])
            .expect("measured heights");
        frame(&mut app, window);
        let measured = app.virtual_list_state(&list).expect("state");
        assert_eq!(
            (measured.offset.y, measured.first),
            (px(0.0), 0),
            "零高 → 真实高度不得跳底"
        );
        assert_eq!(content_height(&app, window, container), px(1_000.0));
    }

    #[test]
    fn overflowing_extent_totals_are_rejected_before_any_state_change() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 3);
        frame(&mut app, window);
        let before = app.virtual_list_state(&list).expect("state");
        let requests = app.frame_requests();
        match app.set_virtual_extents(&list, &[px(3e38), px(3e38), px(1.0)]) {
            Err(EngineError::InvalidVirtualExtent { index: 1, value }) => {
                assert_eq!(value, px(3e38));
            }
            other => panic!("累计溢出必须是 InvalidVirtualExtent：{other:?}"),
        }
        assert_eq!(
            content_height(&app, window, container),
            px(75.0),
            "错误路径不得半写 content"
        );
        assert_eq!(
            app.virtual_list_state(&list).expect("state"),
            before,
            "错误路径不改状态（先校验、后写入）"
        );
        assert_eq!(app.frame_requests(), requests, "错误路径不请求帧");
        validate_extents(&[px(3e38), px(1.0), px(1.0)]).expect("finite total");

        let (_runtime, mut app, window, container) = app_with_container();
        match app.make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: Some(vec![px(3e38), px(3e38)].into_boxed_slice()),
                overscan: 0,
                content_width: None,
            },
        ) {
            Err(EngineError::InvalidVirtualExtent { index: 1, .. }) => {}
            other => panic!("预置高度累计溢出必须是 InvalidVirtualExtent：{other:?}"),
        }
        let tree = app.window(window).expect("window").tree();
        assert!(
            tree.virtual_slot(container).is_none(),
            "失败入口不得写虚拟槽"
        );
        assert!(
            tree.scroll_slot(container).is_none(),
            "失败入口不得写滚动槽"
        );
    }

    #[test]
    fn an_empty_list_accepts_empty_extents_and_rejects_any_index() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 0);
        frame(&mut app, window);
        app.set_virtual_extents(&list, &[]).expect("empty extents");
        frame(&mut app, window);
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!(
            (state.count, state.first, state.last, state.mounted),
            (0, 0, 0, 0)
        );
        match app.scroll_to_item(&list, 0, ItemAlign::Nearest) {
            Err(EngineError::VirtualListExtents {
                expected: 0,
                actual: 1,
            }) => {}
            other => panic!("空列表任意 index 都越界：{other:?}"),
        }
        assert_eq!(content_height(&app, window, container), px(0.0));
    }

    #[test]
    fn config_extents_are_adopted_and_stale_heights_are_dropped() {
        let (_rt, mut app, window, container, list) =
            fixture(px(200.0), 0, Some(vec![px(100.0); 10]));
        set_items(&mut app, &list, 10);
        frame(&mut app, window);
        assert_eq!(content_height(&app, window, container), px(1_000.0));
        let handle = app.scroll_handle(window, container).expect("handle");
        app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(350.0)))
            .expect("scroll");
        frame(&mut app, window);
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!((state.first, state.last), (3, 5), "350..450 覆盖第 3、4 行");

        let requests = app.frame_requests();
        set_items(&mut app, &list, 5);
        assert_eq!(
            app.frame_requests() - requests,
            1,
            "条目数变化 + 锚点补偿也只唤醒一帧（I3）"
        );
        assert_eq!(
            scroll_offset(&app, window, container),
            px(650.0),
            "3*200 + 50"
        );
        frame(&mut app, window);
        assert_eq!(content_height(&app, window, container), px(1_000.0));
        let mounted = mounted_rows(&app, window, &list);
        assert_eq!(
            mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![3],
            "650..750 只覆盖第 3 行"
        );
        for (index, row) in mounted {
            let bounds = row_bounds(&app, window, container, row);
            assert_eq!(
                bounds.origin.y,
                px(index as f32 * 200.0),
                "row {index} 回落到单一 extent 的 top"
            );
            assert_eq!(bounds.size.height, px(200.0), "row {index} 回落 height");
        }

        app.set_virtual_extents(&list, &[px(100.0); 5])
            .expect("extents");
        assert_eq!(scroll_offset(&app, window, container), px(350.0));
        assert_eq!(content_height(&app, window, container), px(500.0));

        let (_runtime, mut app, window, container) = app_with_container();
        match app.make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: Some(vec![px(25.0), px(f32::NAN)].into_boxed_slice()),
                overscan: 0,
                content_width: None,
            },
        ) {
            Err(EngineError::InvalidVirtualExtent { index: 1, .. }) => {}
            other => panic!("预置高度非法必须是 InvalidVirtualExtent：{other:?}"),
        }
    }

    #[cfg(feature = "test-support")]
    struct TableFixture {
        _runtime: tokio::runtime::Runtime,
        app: App,
        window: WindowId,
        table: NodeId,
        header_row: NodeId,
        header_cell: NodeId,
        viewport: NodeId,
        list: VirtualList,
        fillers: Vec<NodeId>,
    }

    #[cfg(feature = "test-support")]
    fn table_fixture() -> TableFixture {
        use crate::a11y::{A11yOverride, A11yRole};

        fn fixed_style(width: f32, height: f32) -> crate::paint::style::Style {
            StyleBuilder::new().size(px(width), px(height)).build()
        }
        fn role(role: A11yRole) -> A11yOverride {
            A11yOverride {
                role: Some(role),
                ..A11yOverride::default()
            }
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: "e9c".into(),
            size: LogicalSize::new(px(400.0), px(300.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("window").tree().root();
        let (table, header_row, header_cell, viewport, fillers) = {
            let tree = app.window_mut(window).expect("window").tree_mut();
            let mut table_style = fixed_style(200.0, 200.0);
            table_style.flex_direction(taffy::style::FlexDirection::Column);
            let table = NodeBuilder::boxed()
                .a11y(role(A11yRole::Table))
                .style(table_style)
                .build(tree, root)
                .expect("table");
            let header_box = NodeBuilder::boxed()
                .style(fixed_style(200.0, 20.0))
                .build(tree, table)
                .expect("header box");
            let header_row = NodeBuilder::boxed()
                .a11y(role(A11yRole::Row))
                .style(fixed_style(200.0, 20.0))
                .build(tree, header_box)
                .expect("header row");
            let header_cell = NodeBuilder::boxed()
                .a11y(A11yOverride {
                    role: Some(A11yRole::ColumnHeader),
                    label: Some(smol_str::SmolStr::new_static("价格")),
                    ..A11yOverride::default()
                })
                .style(fixed_style(100.0, 20.0))
                .build(tree, header_row)
                .expect("header cell");
            let mut viewport_style = fixed_style(200.0, 60.0);
            viewport_style.position(taffy::style::Position::Relative);
            viewport_style.clip = Clip::Bounds;
            let viewport = NodeBuilder::boxed()
                .style(viewport_style)
                .build(tree, table)
                .expect("viewport");
            let fillers = (0..20)
                .map(|index| {
                    NodeBuilder::boxed()
                        .layout_override(LogicalRect::new(
                            px(0.0),
                            px(240.0 + index as f32 * 2.0),
                            px(10.0),
                            px(2.0),
                        ))
                        .build(tree, root)
                        .expect("filler")
                })
                .collect();
            (table, header_row, header_cell, viewport, fillers)
        };
        frame(&mut app, window);
        let list = app
            .make_virtual_list(
                window,
                viewport,
                VirtualListConfig {
                    extent: px(20.0),
                    overscan: 0,
                    content_width: None,
                    extents: None,
                },
            )
            .expect("virtual list");
        app.set_virtual_items(&list, 2, row_item_builder)
            .expect("items");
        frame(&mut app, window);
        TableFixture {
            _runtime: runtime,
            app,
            window,
            table,
            header_row,
            header_cell,
            viewport,
            list,
            fillers,
        }
    }

    #[cfg(feature = "test-support")]
    fn row_item_builder(index: usize) -> NodeBuilder {
        NodeBuilder::boxed()
            .id(format!("row{index}"))
            .a11y(crate::a11y::A11yOverride {
                role: Some(crate::a11y::A11yRole::Row),
                ..crate::a11y::A11yOverride::default()
            })
    }

    #[cfg(feature = "test-support")]
    fn take_a11y(app: &mut App, window: WindowId) -> Vec<crate::a11y::A11yTreeSnapshot> {
        let mut batches = Vec::new();
        while let Some(snapshot) = app.a11y_take(window) {
            batches.push(snapshot);
        }
        batches
    }

    #[cfg(feature = "test-support")]
    fn a11y_record(
        batches: &[crate::a11y::A11yTreeSnapshot],
        node: NodeId,
    ) -> Option<&crate::a11y::A11yNode> {
        batches.iter().find_map(|snapshot| snapshot.node_for(node))
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn count_change_marks_the_collection_subtree_a11y_dirty() {
        use crate::{
            a11y::adapter::to_tree_update,
            test_support::a11y::{ShadowTree, assert_contract_holds},
        };

        let TableFixture {
            _runtime,
            mut app,
            window,
            table,
            header_row,
            header_cell,
            viewport,
            list,
            fillers,
        } = table_fixture();

        let mut shadow = ShadowTree::new();
        let full = take_a11y(&mut app, window);
        assert!(
            full.first().is_some_and(|snapshot| snapshot.full),
            "首笔必须是全树"
        );
        for snapshot in &full {
            assert_contract_holds(&mut shadow, &to_tree_update(snapshot));
        }
        assert_eq!(
            a11y_record(&full, header_row).expect("表头行").row_count,
            Some(3),
            "1 表头行 + 2 条目"
        );
        assert_eq!(
            a11y_record(&full, header_cell)
                .expect("表头单元格")
                .row_count,
            Some(3),
            "表头单元格的行数同样来自集合推导"
        );
        assert_eq!(a11y_record(&full, table).expect("表").row_count, Some(3));
        assert_eq!(
            a11y_record(&full, viewport).expect("行窗口").size_of_set,
            Some(2),
            "集合容器的 size_of_set = slot.count"
        );

        let requests = app.frame_requests();
        app.set_virtual_items(&list, 10, row_item_builder)
            .expect("items");
        assert!(app.frame_requests() > requests, "条目数变化必须唤醒一帧");
        frame(&mut app, window);
        let incremental = take_a11y(&mut app, window);
        assert!(!incremental.is_empty(), "条目数变化必须产出 a11y 交付");
        assert!(
            incremental.iter().all(|snapshot| !snapshot.full),
            "count 变化只该产生增量笔，不得全树重建"
        );
        for snapshot in &incremental {
            assert_contract_holds(&mut shadow, &to_tree_update(snapshot));
        }

        assert_eq!(
            a11y_record(&incremental, header_row)
                .expect("表头行必须重进增量笔（集合子树脏标记）")
                .row_count,
            Some(11),
            "1 表头行 + 10 条目"
        );
        assert_eq!(
            a11y_record(&incremental, header_cell)
                .expect("表头单元格必须重进增量笔")
                .row_count,
            Some(11)
        );
        assert_eq!(
            a11y_record(&incremental, table).expect("表").row_count,
            Some(11)
        );
        assert_eq!(
            a11y_record(&incremental, viewport)
                .expect("行窗口")
                .size_of_set,
            Some(10)
        );

        let tree_len = app.window(window).expect("window").tree().len();
        let delivered: usize = incremental
            .iter()
            .map(|snapshot| snapshot.nodes.len())
            .sum();
        assert!(
            delivered < tree_len,
            "增量笔不得退化为全树：重发 {delivered} / 共 {tree_len}"
        );
        assert!(
            fillers
                .iter()
                .all(|filler| a11y_record(&incremental, *filler).is_none()),
            "无关填充子树不得被重发"
        );

        let (index, row) = mounted_rows(&app, window, &list)
            .into_iter()
            .find(|(index, _)| *index == 2)
            .expect("count=10、视口 60/行高 20 ⇒ 挂载第 0..3 行");
        let record = a11y_record(&incremental, row).expect("新挂载行必须进增量笔");
        assert_eq!(
            record.row_index,
            Some(1 + index),
            "数据行逻辑行号含表头偏移"
        );
        assert_eq!(record.row_count, Some(11));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn an_unchanged_count_keeps_the_collection_a11y_dirty_set_minimal() {
        let TableFixture {
            _runtime,
            mut app,
            window,
            header_row,
            viewport,
            list,
            ..
        } = table_fixture();
        let _ = take_a11y(&mut app, window);
        assert!(
            take_a11y(&mut app, window).is_empty(),
            "交付后不得残留 a11y 工作"
        );

        let requests = app.frame_requests();
        app.set_virtual_items(&list, 2, row_item_builder)
            .expect("items");
        assert_eq!(app.frame_requests(), requests, "条目数不变 ⇒ 不出帧（I3）");

        let incremental = take_a11y(&mut app, window);
        assert!(
            !incremental.is_empty(),
            "窗口节点自身仍会标 A11Y（既有语义）"
        );
        assert!(incremental.iter().all(|snapshot| !snapshot.full));
        assert!(
            a11y_record(&incremental, header_row).is_none(),
            "条目数不变不得把集合子树标脏"
        );
        assert_eq!(
            a11y_record(&incremental, viewport)
                .expect("窗口节点")
                .size_of_set,
            Some(2)
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn count_change_without_a_collection_root_does_not_dirty_the_whole_tree() {
        let (_runtime, mut app, window, _container, list) = fixture(px(20.0), 0, None);
        set_items(&mut app, &list, 2);
        frame(&mut app, window);
        let _ = take_a11y(&mut app, window);

        set_items(&mut app, &list, 10);
        frame(&mut app, window);
        let incremental = take_a11y(&mut app, window);
        assert!(!incremental.is_empty());
        let tree_len = app.window(window).expect("window").tree().len();
        let delivered: usize = incremental
            .iter()
            .map(|snapshot| snapshot.nodes.len())
            .sum();
        assert!(
            delivered <= 6,
            "裸列表只标窗口 + 新挂载行，不得整树标脏（重发 {delivered} / 共 {tree_len}）"
        );
    }

    fn keyed_row(index: usize) -> NodeBuilder {
        NodeBuilder::boxed().id(format!("row{index}"))
    }

    fn set_keyed(app: &mut App, list: &VirtualList, keys: &[u64]) {
        let keys = keys.to_vec();
        let count = keys.len();
        app.set_virtual_items_keyed(list, count, move |index| keys[index], keyed_row)
            .expect("keyed items");
    }

    fn container_order(app: &App, window: WindowId, container: NodeId) -> Vec<NodeId> {
        app.window(window)
            .expect("window")
            .tree()
            .children_ids(container)
            .collect()
    }

    fn scroll_wheel(
        app: &mut App,
        window: WindowId,
        container: NodeId,
        phase: ScrollPhase,
        delta: f32,
    ) {
        let bounds = app
            .window(window)
            .expect("window")
            .tree()
            .get(container)
            .expect("container")
            .layout()
            .bounds;
        let position = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        app.advance_clock(Duration::from_millis(16));
        let _ = app.dispatch_input_tracked_for_test(
            window,
            InputEvent::Scroll {
                position,
                delta: LogicalPoint::new(px(0.0), px(delta)),
                unit: ScrollUnit::Pixel,
                phase,
                modifiers: Modifiers::empty(),
                timestamp: Instant::now(),
            },
        );
    }

    #[test]
    fn keyed_insert_deletes_only_changed_rows_and_preserves_survivor_nodes() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        let keys: Vec<u64> = (0..10).map(|index| 1_000 + index as u64).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let initial = mounted_rows(&app, window, &list);
        assert_eq!(
            initial.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        let node_of = |key: u64, mounted: &[(usize, NodeId)]| {
            mounted
                .iter()
                .find(|(index, _)| keys[*index] == key)
                .map(|(_, row)| *row)
                .expect("mounted key")
        };
        let survivor = node_of(1_002, &initial);
        let builds = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&builds);
        let mut inserted = Vec::with_capacity(11);
        inserted.push(999);
        inserted.extend_from_slice(&keys);
        let keyed = inserted.clone();
        let requests = app.frame_requests();
        app.set_virtual_items_keyed(
            &list,
            inserted.len(),
            move |index| keyed[index],
            move |index| {
                counter.set(counter.get() + 1);
                keyed_row(index)
            },
        )
        .expect("insert");
        assert_eq!(
            builds.get(),
            0,
            "锚点保持时窗口内的 items 不变，不得重建任何行"
        );
        assert_eq!(
            app.frame_requests() - requests,
            1,
            "一次 keyed 更新只允许唤醒一帧"
        );
        let after = mounted_rows(&app, window, &list);
        assert_eq!(
            after.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5],
            "插入到锚点上方后可见窗口按新 index 平移"
        );
        assert_eq!(
            after
                .iter()
                .find(|(index, _)| *index == 3)
                .map(|(_, row)| *row),
            Some(survivor),
            "同 key 行移动后必须复用原 NodeId"
        );
        assert_eq!(
            container_order(&app, window, container),
            after.iter().map(|(_, row)| *row).collect::<Vec<_>>(),
            "容器子节点顺序必须等于 keyed 窗口顺序"
        );
        let handle = app.scroll_handle(window, list.node()).expect("handle");
        app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(0.0)))
            .expect("scroll home");
        frame(&mut app, window);
        assert_eq!(
            builds.get(),
            1,
            "滚回顶部只允许挂载新进入窗口的 key999 一行"
        );
        let home = mounted_rows(&app, window, &list);
        assert_eq!(
            home.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            home.iter()
                .find(|(index, _)| *index == 1)
                .map(|(_, row)| *row),
            Some(node_of(1_000, &initial)),
            "key1000 从 index0 平移到 index1 后仍复用原节点"
        );
    }

    #[test]
    fn keyed_delete_and_move_keep_identity_and_recycle_only_removed_rows() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        let keys: Vec<u64> = (0..10).map(|index| 100 + index as u64).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let before = mounted_rows(&app, window, &list);
        let row_of = |mounted: &[(usize, NodeId)], index: usize| {
            mounted
                .iter()
                .find(|(mounted, _)| *mounted == index)
                .map(|(_, row)| *row)
                .expect("mounted row")
        };
        let key1_row = row_of(&before, 1);
        let key2_row = row_of(&before, 2);
        let mut rotated = keys.clone();
        rotated.swap(1, 2);
        let keyed = rotated.clone();
        app.set_virtual_items_keyed(&list, rotated.len(), move |index| keyed[index], keyed_row)
            .expect("move");
        let after = mounted_rows(&app, window, &list);
        assert_eq!(
            row_of(&after, 1),
            key2_row,
            "key102 移到 index1 后复用原 NodeId"
        );
        assert_eq!(
            row_of(&after, 2),
            key1_row,
            "key101 移到 index2 后复用原 NodeId"
        );
        assert_eq!(
            container_order(&app, window, container),
            after.iter().map(|(_, row)| *row).collect::<Vec<_>>()
        );
        let removed_row = key1_row;
        let removed_key = rotated[2];
        let mut deleted = rotated.clone();
        deleted.remove(2);
        let keyed = deleted.clone();
        app.set_virtual_items_keyed(&list, deleted.len(), move |index| keyed[index], keyed_row)
            .expect("delete");
        assert!(
            app.window(window)
                .expect("window")
                .tree()
                .get(removed_row)
                .is_err(),
            "删除 key 后旧行必须从树回收"
        );
        assert!(
            !deleted.contains(&removed_key),
            "测试数据必须真正删除该 key"
        );
        frame(&mut app, window);
        let mounted = mounted_rows(&app, window, &list);
        assert_eq!(
            mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(row_of(&mounted, 1), key2_row);
        assert_eq!(
            container_order(&app, window, container),
            mounted.iter().map(|(_, row)| *row).collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_unchanged_keyed_list_does_not_rebuild_mounted_rows_or_request_frames() {
        let (_rt, mut app, window, _container, list) = fixture(px(20.0), 0, None);
        let keys: Vec<u64> = (0..20).map(|index| 7_000 + index as u64).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let before = mounted_rows(&app, window, &list);
        let requests = app.frame_requests();
        let builds = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&builds);
        let keyed = keys.clone();
        app.set_virtual_items_keyed(
            &list,
            keys.len(),
            move |index| keyed[index],
            move |index| {
                counter.set(counter.get() + 1);
                keyed_row(index)
            },
        )
        .expect("same keys");
        assert_eq!(builds.get(), 0, "同 key/count 不得重建任何行");
        assert_eq!(app.frame_requests(), requests, "无变化不得请求帧");
        assert_eq!(
            mounted_rows(&app, window, &list),
            before,
            "无变化不得移动/重挂载行"
        );
    }

    #[test]
    fn one_row_paint_update_damages_only_that_row() {
        let (_rt, mut app, window, _container, list) = fixture(px(20.0), 0, None);
        set_keyed(&mut app, &list, &(0..20u64).collect::<Vec<_>>());
        frame(&mut app, window);
        let mounted = mounted_rows(&app, window, &list);
        let (target_index, target) = mounted[2];
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(target);
        let row_rect = app
            .window(window)
            .expect("window")
            .tree()
            .get(target)
            .expect("row")
            .layout()
            .bounds;
        frame(&mut app, window);
        let scene = app
            .window(window)
            .expect("window")
            .pending_scene()
            .expect("scene");
        let factor = scene.meta().scale.factor();
        let to_device = |rect: LogicalRect| {
            DeviceRect::new(
                dp((rect.origin.x.value() * factor) as i32),
                dp((rect.origin.y.value() * factor) as i32),
                dp(((rect.origin.x + rect.size.width).value() * factor) as i32),
                dp(((rect.origin.y + rect.size.height).value() * factor) as i32),
            )
        };
        let damaged = scene.damage().rects();
        let target_device = to_device(row_rect);
        assert!(
            damaged
                .iter()
                .any(|rect| rect.overlaps_inclusive(target_device)),
            "单行更新必须覆盖该行 damage：{damaged:?} row={row_rect:?} index={target_index}"
        );
        for (index, row) in mounted {
            if index == target_index {
                continue;
            }
            let bounds = app
                .window(window)
                .expect("window")
                .tree()
                .get(row)
                .expect("row")
                .layout()
                .bounds;
            let device = to_device(bounds);
            let covered = damaged.iter().any(|rect| {
                rect.x0 <= device.x0
                    && rect.y0 <= device.y0
                    && rect.x1 >= device.x1
                    && rect.y1 >= device.y1
            });
            assert!(
                !covered,
                "单行更新不得整片重绘其它行：index={index} rects={damaged:?}"
            );
        }
    }

    #[test]
    fn rewindow_runs_at_most_once_per_frame() {
        let (_rt, mut app, window, _container, list) = fixture(px(20.0), 0, None);
        set_keyed(&mut app, &list, &(0..50u64).collect::<Vec<_>>());
        frame(&mut app, window);
        let before = app
            .window(window)
            .expect("window")
            .tree()
            .virtual_rewindow_calls();
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_structure(list.node());
        frame(&mut app, window);
        let after = app
            .window(window)
            .expect("window")
            .tree()
            .virtual_rewindow_calls();
        assert_eq!(after - before, 1, "每帧每容器只允许一次 rewindow");
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn inertia_scroll_keeps_the_mounted_window_equal_to_the_scroll_truth() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        let keys: Vec<u64> = (0..1_000u64).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        scroll_wheel(&mut app, window, container, ScrollPhase::Begin, 0.0);
        for _ in 0..4 {
            scroll_wheel(&mut app, window, container, ScrollPhase::Update, -8.0);
        }
        scroll_wheel(&mut app, window, container, ScrollPhase::End, 0.0);
        assert!(
            crate::app::scroll::has_momentum(&app, window),
            "真输入 End 后必须启动解析式惯性"
        );
        let mut frames = 0usize;
        let mut costs = Vec::with_capacity(10);
        let mut max_rewindows = 0usize;
        while crate::app::scroll::has_momentum(&app, window) && frames < 10 {
            app.advance_clock(Duration::from_millis(16));
            let rewindows_before = app
                .window(window)
                .expect("window")
                .tree()
                .virtual_rewindow_calls();
            let started = Instant::now();
            let _ = app.frame(window).expect("window").expect("inertia frame");
            costs.push(started.elapsed());
            let rewindows_after = app
                .window(window)
                .expect("window")
                .tree()
                .virtual_rewindow_calls();
            let delta = rewindows_after - rewindows_before;
            assert!(
                (1..=2).contains(&delta),
                "惯性帧 rewindow 次数必须为 pre-layout+post-layout 的 1..=2：{delta}"
            );
            max_rewindows = max_rewindows.max(delta);
            let state = app.virtual_list_state(&list).expect("state");
            let mounted = mounted_rows(&app, window, &list);
            assert_eq!(
                mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
                (state.first..state.last).collect::<Vec<_>>(),
                "惯性帧 mounted 窗口必须等于 C1 单一真值派生窗口"
            );
            frames += 1;
        }
        assert!(frames > 0, "测试必须覆盖惯性帧");
        costs.sort_unstable();
        let p95 = costs[costs.len() * 95 / 100];
        assert!(
            p95 < Duration::from_millis(50),
            "惯性帧 p95 必须 <50ms：{p95:?}"
        );
        eprintln!(
            "M3-C2 inertia+virtual frame p50={:?} p95={p95:?} max_rewindows={max_rewindows}",
            costs[costs.len() / 2]
        );
        scroll_wheel(&mut app, window, container, ScrollPhase::Begin, 0.0);
        scroll_wheel(&mut app, window, container, ScrollPhase::Update, -8.0);
        scroll_wheel(&mut app, window, container, ScrollPhase::End, 0.0);
        app.scroll_to_item(&list, 500, crate::interaction::ItemAlign::Start)
            .expect("scroll to item");
        assert!(
            !crate::app::scroll::has_momentum(&app, window),
            "scroll_to_item 必须取消惯性"
        );
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!((state.first, state.last), (500, 505));
        assert_eq!(
            mounted_rows(&app, window, &list)
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            (500..505).collect::<Vec<_>>()
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn inertia_frames_layout_new_rows_with_nonzero_bounds_in_the_same_frame() {
        let (_rt, mut app, window, container, list) = fixture(px(25.0), 0, None);
        set_items(&mut app, &list, 1_000);
        frame(&mut app, window);
        scroll_wheel(&mut app, window, container, ScrollPhase::Begin, 0.0);
        for _ in 0..4 {
            scroll_wheel(&mut app, window, container, ScrollPhase::Update, -30.0);
        }
        scroll_wheel(&mut app, window, container, ScrollPhase::End, 0.0);
        assert!(crate::app::scroll::has_momentum(&app, window));
        let mut previous: Vec<usize> = mounted_rows(&app, window, &list)
            .into_iter()
            .map(|(index, _)| index)
            .collect();
        let mut frames = 0usize;
        let mut mounted_new_rows = false;
        while crate::app::scroll::has_momentum(&app, window) && frames < 8 {
            app.advance_clock(Duration::from_millis(16));
            let _ = app.frame(window).expect("window").expect("inertia frame");
            let mounted = mounted_rows(&app, window, &list);
            let slot = app
                .window(window)
                .expect("window")
                .tree()
                .virtual_slot(list.node())
                .expect("virtual slot");
            for &(index, row) in &mounted {
                let (top, height) = virtual_list::row_top_height(slot, index);
                let bounds = row_bounds(&app, window, container, row);
                assert_eq!(
                    bounds.origin.y, top,
                    "惯性帧 frame={frames} row={index} 必须在当帧完成布局（top）"
                );
                assert_eq!(
                    bounds.size.height, height,
                    "惯性帧 frame={frames} row={index} 必须在当帧完成布局（height）"
                );
            }
            let current: Vec<usize> = mounted.iter().map(|(index, _)| *index).collect();
            mounted_new_rows |= current.iter().any(|index| !previous.contains(index));
            previous = current;
            frames += 1;
        }
        assert!(frames > 0, "必须覆盖惯性帧");
        assert!(
            mounted_new_rows,
            "惯性帧必须发生新行挂载，才能覆盖 pre-layout rewindow 回归"
        );
    }

    #[test]
    fn keyed_reorder_carries_variable_extents_with_the_key() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 2, None);
        let keys: Vec<u64> = (0..6).map(|index| 300 + index as u64).collect();
        set_keyed(&mut app, &list, &keys);
        app.set_virtual_extents(
            &list,
            &[px(20.0), px(50.0), px(60.0), px(30.0), px(20.0), px(20.0)],
        )
        .expect("extents");
        frame(&mut app, window);
        let before = mounted_rows(&app, window, &list);
        let row_of = |mounted: &[(usize, NodeId)], index: usize| {
            mounted
                .iter()
                .find(|(mounted, _)| *mounted == index)
                .map(|(_, row)| *row)
                .expect("mounted row")
        };
        let key12_row = row_of(&before, 2);
        let key13_row = row_of(&before, 3);
        let rotated = [300_u64, 301, 303, 302, 304, 305];
        let keyed = rotated;
        app.set_virtual_items_keyed(&list, 6, move |index| keyed[index], keyed_row)
            .expect("reorder");
        frame(&mut app, window);
        let after = mounted_rows(&app, window, &list);
        assert_eq!(row_of(&after, 2), key13_row, "key13 保留 NodeId");
        assert_eq!(row_of(&after, 3), key12_row, "key12 保留 NodeId");
        let index2 = row_bounds(&app, window, container, key13_row);
        assert_eq!(index2.origin.y, px(70.0), "key13 高度 30 跟 key 移动");
        assert_eq!(index2.size.height, px(30.0));
        let index3 = row_bounds(&app, window, container, key12_row);
        assert_eq!(index3.origin.y, px(100.0), "key12 高度 60 跟 key 移动");
        assert_eq!(index3.size.height, px(60.0));
    }

    #[test]
    fn duplicate_keys_remain_mountable_and_unique_per_index() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        let keys = [7_u64, 7, 7, 8, 9, 10, 11, 12, 13, 14];
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let mut rotated = keys;
        rotated.swap(0, 2);
        let keyed = rotated;
        app.set_virtual_items_keyed(&list, rotated.len(), move |index| keyed[index], keyed_row)
            .expect("duplicate move");
        frame(&mut app, window);
        let after = mounted_rows(&app, window, &list);
        let mut seen: ahash::HashSet<NodeId> = ahash::HashSet::default();
        let unique = after.iter().all(|(_, row)| seen.insert(*row));
        assert!(unique, "每个 index 必须挂载唯一行");
        assert_eq!(
            container_order(&app, window, container),
            after.iter().map(|(_, row)| *row).collect::<Vec<_>>()
        );
        assert_eq!(frame_window(&app, window, &list), after);
    }

    fn frame_window(app: &App, window: WindowId, list: &VirtualList) -> Vec<(usize, NodeId)> {
        let state = app.virtual_list_state(list).expect("state");
        let mounted = mounted_rows(app, window, list);
        assert_eq!(
            mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            (state.first..state.last).collect::<Vec<_>>()
        );
        mounted
    }

    #[test]
    fn keyed_window_is_a_differential_oracle_under_random_scroll_positions() {
        let (_rt, mut app, window, _container, list) = fixture(px(20.0), 0, None);
        let count = 100_000;
        let keys: Vec<u64> = (0..count as u64).map(|index| index * 2 + 1).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let handle = app
            .scroll_handle(window, list.node())
            .expect("scroll handle");
        let viewport = app
            .virtual_list_state(&list)
            .expect("state")
            .viewport
            .height;
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut durations = Vec::with_capacity(80);
        for _ in 0..80 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let max = (px(20.0) * count as f32 - viewport).max(LogicalPx::ZERO);
            let offset = px((seed >> 11) as f32 % (max.value() + 1.0));
            let started = Instant::now();
            app.scroll_to(&handle, LogicalPoint::new(LogicalPx::ZERO, offset))
                .expect("scroll");
            frame(&mut app, window);
            durations.push(started.elapsed());
            let state = app.virtual_list_state(&list).expect("state");
            let mounted = mounted_rows(&app, window, &list);
            assert_eq!(
                mounted.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
                (state.first..state.last).collect::<Vec<_>>(),
                "随机 offset {offset:?} 的差分窗口不一致"
            );
            assert!(mounted.len() <= 7, "windowing 必须保持常量级 mounted");
        }
        let at_least = durations
            .iter()
            .filter(|elapsed| **elapsed < Duration::from_millis(50))
            .count();
        assert!(
            at_least >= 76,
            "滚动帧 p95 必须 <50ms（headless debug）：{}",
            durations.len()
        );
        let mut sorted = durations;
        sorted.sort_unstable();
        eprintln!(
            "M3-C2 keyed scroll p50={:?} p95={:?} max={:?}",
            sorted[sorted.len() / 2],
            sorted[sorted.len() * 95 / 100],
            sorted.last().expect("samples")
        );
        let mut updated = keys.clone();
        updated[count / 2] = u64::MAX;
        let keyed = updated.clone();
        let started = Instant::now();
        app.set_virtual_items_keyed(&list, updated.len(), move |index| keyed[index], keyed_row)
            .expect("large update");
        let update_cost = started.elapsed();
        assert!(
            update_cost < Duration::from_millis(50),
            "100k 列表单 key 更新必须 O(变化项)：{update_cost:?}"
        );
        eprintln!("M3-C2 100k single-key update={update_cost:?}");
        frame(&mut app, window);
        let state = app.virtual_list_state(&list).expect("state");
        assert_eq!(
            mounted_rows(&app, window, &list)
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            (state.first..state.last).collect::<Vec<_>>()
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn keyed_move_keeps_a11y_node_identity_and_collection_order() {
        let (_rt, mut app, window, container, list) = fixture(px(20.0), 0, None);
        let keys: Vec<u64> = (0..10).map(|index| 900 + index as u64).collect();
        set_keyed(&mut app, &list, &keys);
        frame(&mut app, window);
        let _ = take_a11y(&mut app, window);
        let before = mounted_rows(&app, window, &list);
        let node = before[2].1;
        let mut rotated = keys.clone();
        rotated.swap(0, 1);
        let keyed = rotated.clone();
        app.set_virtual_items_keyed(&list, rotated.len(), move |index| keyed[index], keyed_row)
            .expect("move");
        frame(&mut app, window);
        let after = mounted_rows(&app, window, &list);
        assert!(
            after.iter().any(|(_, row)| *row == node),
            "移动的 key 必须保留同一 a11y NodeId"
        );
        assert_eq!(
            container_order(&app, window, container),
            after.iter().map(|(_, row)| *row).collect::<Vec<_>>(),
            "a11y/命中顺序必须按 keyed index 排序"
        );
        let batches = take_a11y(&mut app, window);
        assert!(
            batches.iter().all(|snapshot| !snapshot.full),
            "keyed 移动只允许增量 a11y 交付"
        );
    }
}
