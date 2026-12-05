use smallvec::SmallVec;

use crate::{
    app::App,
    error::EngineError,
    layout::LayoutReport,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::id::NodeId,
    popup::{
        PlacementInput, PlacementOutcome, PopupDiagnostic, PopupId, PopupState, PopupTier,
        max_size_for,
    },
    text::TextLayoutReport,
    window::WindowId,
};

const MAX_PLACEMENT_PASSES: usize = 2;

const MAX_PLACE_TEXT_PASSES: usize = 4;

fn merge_layout(target: &mut Option<LayoutReport>, report: LayoutReport) {
    match target {
        Some(existing) => {
            existing.laid_out += report.laid_out;
            existing.moved += report.moved;
            existing.cache_hits += report.cache_hits;
            existing.cache_misses += report.cache_misses;
            existing.bounds_updated += report.bounds_updated;
        }
        None => *target = Some(report),
    }
}

fn merge_text_layout(target: &mut Option<TextLayoutReport>, report: TextLayoutReport) {
    match target {
        Some(existing) => {
            existing.laid += report.laid;
            existing.reused += report.reused;
            existing.reruns += report.reruns;
            existing.rasterized += report.rasterized;
            existing.tiles_reused += report.tiles_reused;
            existing.atlas_rebuilds += report.atlas_rebuilds;
            existing.atlas_evictions += report.atlas_evictions;
            existing.skipped_glyphs += report.skipped_glyphs;
            existing.skipped_color_glyphs += report.skipped_color_glyphs;
        }
        None => *target = Some(report),
    }
}

fn relayout(
    app: &mut App,
    window: WindowId,
    layout: &mut Option<LayoutReport>,
    text_layout: &mut Option<TextLayoutReport>,
) -> Result<(), EngineError> {
    match app
        .window_mut(window)
        .map(crate::window::Window::layout_if_dirty)
    {
        Some(Ok(Some(report))) => merge_layout(layout, report),
        Some(Ok(None)) => {}
        Some(Err(error)) => return Err(error),
        None => return Err(EngineError::UnknownWindow { window }),
    }
    resolve_text_evictions(|| text_eviction_pass(app, window, text_layout))
}

fn resolve_text_evictions(
    mut pass: impl FnMut() -> Result<bool, EngineError>,
) -> Result<(), EngineError> {
    let mut rounds = 0usize;
    loop {
        let evicted = pass()?;
        if !evicted || rounds >= MAX_PLACE_TEXT_PASSES {
            return Ok(());
        }
        rounds += 1;
    }
}

fn text_eviction_pass(
    app: &mut App,
    window: WindowId,
    text_layout: &mut Option<TextLayoutReport>,
) -> Result<bool, EngineError> {
    match app.layout_text(window) {
        Some(Ok(report)) => merge_text_layout(text_layout, report),
        Some(Err(error)) => return Err(error),
        None => return Err(EngineError::UnknownWindow { window }),
    }
    app.rewindow_virtuals(window);
    if app.clamp_scroll_offsets(window) {
        app.wake();
    }
    let Some(Ok(resolution)) = app.resolve_canvas_text(window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    Ok(resolution.evicted)
}

fn layout_rect(tree: &crate::node::tree::NodeTree, node: NodeId) -> LogicalRect {
    tree.get(node)
        .map_or(LogicalRect::default(), |entry| entry.layout().bounds)
}

struct Solved {
    id: PopupId,
    origin: LogicalPoint,
    size: LogicalSize,
    delta: LogicalPoint,
    resized: bool,
}

fn solve_offsets(
    tree: &crate::node::tree::NodeTree,
    stack: &crate::popup::PopupStack,
    ids: &[PopupId],
    viewport: LogicalSize,
    solved: &mut SmallVec<[Solved; 8]>,
    dismissals: &mut SmallVec<[PopupId; 4]>,
    diagnostics: &mut SmallVec<[PopupDiagnostic; 4]>,
) {
    solved.clear();
    for id in ids.iter().copied() {
        let Ok(entry) = stack.entry(id) else {
            continue;
        };
        if !matches!(entry.state, PopupState::Opening | PopupState::Open) {
            continue;
        }
        if entry.tier == PopupTier::Scrim {
            solved.push(Solved {
                id,
                origin: LogicalPoint::ZERO,
                size: viewport,
                delta: LogicalPoint::ZERO,
                resized: false,
            });
            continue;
        }
        let node = entry.node;
        let current = layout_rect(tree, node);
        let parent = entry.parent;
        let parent_delta = parent
            .and_then(|parent| solved.iter().find(|solved| solved.id == parent))
            .map_or(LogicalPoint::ZERO, |solved| solved.delta);
        let anchor = match crate::popup::anchor::resolve_anchor(tree, entry.anchor) {
            Ok(anchor) => LogicalRect::from_origin_size(anchor.origin + parent_delta, anchor.size),
            Err(crate::popup::PopupError::AnchorNodeMissing { .. }) => {
                dismissals.push(id);
                continue;
            }
            Err(_) => {
                diagnostics.push(PopupDiagnostic::AnchorLost { id });
                continue;
            }
        };
        let avoid = parent.and_then(|parent| {
            solved
                .iter()
                .find(|solved| solved.id == parent)
                .map(|solved| LogicalRect::from_origin_size(solved.origin, solved.size))
        });
        let input = PlacementInput {
            anchor,
            size: current.size,
            viewport,
            avoid,
            spec: entry.placement.clone(),
        };
        let Ok(result) = crate::popup::placement::solve_placement(input) else {
            diagnostics.push(PopupDiagnostic::AnchorLost { id });
            continue;
        };
        solved.push(Solved {
            id,
            origin: result.rect.origin,
            size: result.rect.size,
            delta: LogicalPoint::new(
                px(result.rect.origin.x.value() - current.origin.x.value()),
                px(result.rect.origin.y.value() - current.origin.y.value()),
            ),
            resized: result.resized,
        });
        if result.resized {
            diagnostics.push(PopupDiagnostic::Resized {
                id,
                size: result.rect.size,
            });
        }
    }
}

fn apply_insets(
    app: &mut App,
    window: WindowId,
    viewport: LogicalSize,
    solved: &[Solved],
) -> Result<bool, EngineError> {
    let Some(target) = app.window_mut(window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let (stack, tree) = target.popups_and_tree();
    let mut changed = false;
    for current in solved {
        let Ok(entry) = stack.entry(current.id) else {
            continue;
        };
        if entry.tier == PopupTier::Scrim {
            if tree.set_absolute_size(entry.node, viewport) {
                changed = true;
            }
            continue;
        }
        let live = layout_rect(tree, entry.node);
        if live.origin != current.origin && tree.set_absolute_inset(entry.node, current.origin) {
            changed = true;
        }
        if current.resized
            && let Ok(entry) = stack.entry_mut(current.id)
        {
            entry.constrained_size = Some(live.size);
        }
    }
    Ok(changed)
}

fn constrain_resized(
    app: &mut App,
    window: WindowId,
    viewport: LogicalSize,
    solved: &[Solved],
) -> Result<bool, EngineError> {
    let Some(target) = app.window_mut(window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let (stack, tree) = target.popups_and_tree();
    let mut changed = false;
    for current in solved {
        if !current.resized {
            continue;
        }
        let Ok(entry) = stack.entry(current.id) else {
            continue;
        };
        let max = max_size_for(entry, viewport);
        if stack.max_size_of(current.id) != Some(max) && tree.set_max_size(entry.node, max).is_ok()
        {
            stack.set_max_size(current.id, max);
            changed = true;
        }
    }
    Ok(changed)
}

pub(crate) fn place(
    app: &mut App,
    window: WindowId,
    layout_ran: bool,
) -> Result<Option<PlacementOutcome>, EngineError> {
    let (needs, ids, viewport, order_dirty, viewport_changed) = {
        let Some(target) = app.window(window) else {
            return Ok(None);
        };
        let stack = target.popups();
        let viewport = target.size();
        let viewport_changed = stack.viewport() != viewport;
        let needs = stack.dirty().any()
            || viewport_changed
            || (layout_ran && !stack.is_empty())
            || stack.animating();
        (
            needs,
            stack.depth_ordered(),
            viewport,
            stack.dirty().order,
            viewport_changed,
        )
    };
    if !needs {
        return Ok(None);
    }
    let mut outcome = PlacementOutcome {
        layout: None,
        text_layout: None,
    };
    if ids.is_empty() {
        let Some(target) = app.window_mut(window) else {
            return Ok(None);
        };
        let (stack, _tree) = target.popups_and_tree();
        stack.set_viewport(viewport);
        stack.take_dirty();
        stack.clear_diagnostics();
        return Ok(Some(outcome));
    }
    let mut prepared_layout = false;
    {
        let Some(target) = app.window_mut(window) else {
            return Ok(None);
        };
        let (stack, tree) = target.popups_and_tree();
        stack.set_viewport(viewport);
        stack.take_dirty();
        stack.clear_diagnostics();
        if order_dirty {
            stack.sync_order(tree)?;
        }
        if viewport_changed {
            for id in ids.iter().copied() {
                let Ok(entry) = stack.entry(id) else {
                    continue;
                };
                if entry.tier == PopupTier::Scrim {
                    if tree.set_absolute_size(entry.node, viewport) {
                        prepared_layout = true;
                    }
                    continue;
                }
                let max = max_size_for(entry, viewport);
                if stack.max_size_of(id) != Some(max) && tree.set_max_size(entry.node, max).is_ok()
                {
                    stack.set_max_size(id, max);
                    prepared_layout = true;
                }
            }
        }
    }
    if prepared_layout {
        relayout(app, window, &mut outcome.layout, &mut outcome.text_layout)?;
    }
    let mut dismissals: SmallVec<[PopupId; 4]> = SmallVec::new();
    let mut diagnostics: SmallVec<[PopupDiagnostic; 4]> = SmallVec::new();
    let mut solved: SmallVec<[Solved; 8]> = SmallVec::with_capacity(ids.len());
    for pass in 0..MAX_PLACEMENT_PASSES {
        {
            let Some(target) = app.window(window) else {
                return Ok(None);
            };
            solve_offsets(
                target.tree(),
                target.popups(),
                &ids,
                viewport,
                &mut solved,
                &mut dismissals,
                &mut diagnostics,
            );
        }
        if pass + 1 == MAX_PLACEMENT_PASSES || !constrain_resized(app, window, viewport, &solved)? {
            break;
        }
        relayout(app, window, &mut outcome.layout, &mut outcome.text_layout)?;
    }
    if apply_insets(app, window, viewport, &solved)? {
        relayout(app, window, &mut outcome.layout, &mut outcome.text_layout)?;
    }
    if let Some(target) = app.window_mut(window) {
        let (stack, tree) = target.popups_and_tree();
        stack.sync_rects(tree);
        for current in &solved {
            if let Ok(entry) = stack.entry_mut(current.id)
                && entry.state == PopupState::Opening
            {
                entry.state = PopupState::Open;
            }
        }
    }
    if let Some(target) = app.window_mut(window) {
        let (stack, tree) = target.popups_and_tree();
        for current in &solved {
            let Some((node, pivot)) = stack
                .entry(current.id)
                .ok()
                .map(|entry| (entry.node, entry.paint_center()))
            else {
                continue;
            };
            let Some(mut transform) = tree.popup_transform(node) else {
                continue;
            };
            if transform.scale != 1.0 && transform.pivot != pivot {
                transform.pivot = pivot;
                tree.set_popup_transform(node, Some(transform));
            }
        }
        if !diagnostics.is_empty() {
            for diagnostic in diagnostics {
                stack.push_diagnostic(diagnostic);
            }
        }
    }
    for id in dismissals {
        crate::popup::dismiss::anchor_lost(app, window, id);
    }
    Ok(Some(outcome))
}

#[cfg(test)]
mod tests {
    use super::{MAX_PLACE_TEXT_PASSES, resolve_text_evictions};
    use crate::{error::EngineError, window::WindowId};

    #[test]
    fn text_eviction_passes_are_capped_when_the_atlas_keeps_evicting() {
        let mut passes = 0usize;
        resolve_text_evictions(|| {
            passes += 1;
            Ok(true)
        })
        .expect("上限必须让恒驱逐的循环有限退出");
        assert_eq!(
            passes,
            MAX_PLACE_TEXT_PASSES + 1,
            "首轮必须执行且最多补 MAX_PLACE_TEXT_PASSES 轮"
        );
        assert_eq!(MAX_PLACE_TEXT_PASSES, 4, "与帧主循环的既有收敛上限一致");
    }

    #[test]
    fn text_eviction_passes_stop_at_the_first_clean_resolution() {
        let mut passes = 0usize;
        resolve_text_evictions(|| {
            passes += 1;
            Ok(false)
        })
        .expect("无驱逐时必须收敛");
        assert_eq!(passes, 1);
    }

    #[test]
    fn text_eviction_passes_propagate_errors() {
        let mut passes = 0usize;
        let error = resolve_text_evictions(|| {
            passes += 1;
            Err(EngineError::UnknownWindow {
                window: WindowId::for_test(1),
            })
        })
        .expect_err("错误必须短路循环");
        assert!(matches!(error, EngineError::UnknownWindow { .. }));
        assert_eq!(passes, 1);
    }
}
