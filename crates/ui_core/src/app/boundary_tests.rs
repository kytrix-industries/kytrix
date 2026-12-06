use super::{App, animation::AnimationState, input::InputState, text_pass::TextRuntime};
use crate::{
    app::{a11y::A11yState, window_set::WindowSet},
    math::LogicalRect,
    node::tree::{DirtyState, PaintState, style::StyleState},
    text::atlas::RasterBudget,
    window::{WindowId, WindowOptions, resources},
};

fn app() -> App {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    App::new(runtime.handle().clone())
}

#[test]
fn app_subsystems_are_contiguous_and_start_empty() {
    let app = app();
    assert!(app.window_set.windows.is_empty());
    assert_eq!(app.window_set.next_window_id, 1);
    assert_eq!(
        app.window_set.gpu_budget_bytes,
        resources::DEFAULT_WINDOW_GPU_BUDGET_BYTES
    );
    assert_eq!(app.input_state.events.len(), 0);
    assert_eq!(app.input_state.bindings.len(), 3);
    assert!(app.input_state.held_keys.is_empty());
    assert!(app.a11y_state.handlers.is_empty());
    assert!(app.a11y_state.diagnostics.is_empty());
    assert!(!app.a11y_state.delivered_round);
    assert!(app.animation_state.animations.is_empty());
    assert_eq!(app.animation_state.next_animation, 1);
    assert_eq!(app.animation_state.next_timer, 1);
    assert!(app.animation_state.timers.is_empty());
    assert!(app.animation_state.scroll_momenta.is_empty());
    assert!(app.animation_state.completions.is_empty());
    assert_eq!(
        app.text_runtime.text_budget_frames,
        RasterBudget::DPR_SWITCH_FRAMES as u8
    );
    assert!(app.text_runtime.glyph_pages.is_empty());
    assert!(app.text_runtime.text_dirty_scratch.is_empty());
}

#[test]
fn app_subsystem_defaults_match_a_fresh_engine() {
    let fresh = app();
    let text = TextRuntime::default();
    assert_eq!(
        text.text_budget_frames,
        fresh.text_runtime.text_budget_frames
    );
    assert_eq!(text.atlas_epoch_seen, 0);
    assert_eq!(text.color_atlas_epoch_seen, 0);
    assert_eq!(text.glyph_atlas.page_count(), 0);
    let input = InputState::default();
    assert_eq!(input.bindings.len(), fresh.input_state.bindings.len());
    assert_eq!(
        input.thresholds.drag_distance,
        fresh.input_state.thresholds.drag_distance
    );
    assert_eq!(input.events.len(), 0);
    let a11y = A11yState::default();
    assert!(a11y.delivered.is_empty());
    assert!(a11y.handlers.is_empty());
    let animation = AnimationState::default();
    assert_eq!(animation.next_animation, 1);
    assert_eq!(animation.next_timer, 1);
    let windows = WindowSet::default();
    assert_eq!(windows.next_window_id, 1);
    assert!(windows.focused.is_none());
    assert!(windows.control.is_none());
    assert_eq!(windows.scopes.len(), 0);
}

#[test]
fn node_tree_subsystems_have_neutral_defaults() {
    let dirty = DirtyState::default();
    assert!(dirty.bind.is_empty());
    assert!(dirty.layout.is_empty());
    assert!(dirty.paint.is_empty());
    assert!(dirty.a11y.is_empty());
    assert!(dirty.paint_effects.is_empty());
    assert!(dirty.damage_cleanup.is_empty());
    assert!(dirty.layout_moved.is_empty());
    assert!(dirty.scratch.is_empty());
    let style = StyleState::default();
    assert_eq!(style.epoch, crate::node::tree::style::INITIAL_STYLE_EPOCH);
    assert_eq!(style.computed.len(), 1);
    assert_eq!(style.resolved_epoch, vec![0]);
    assert_eq!(style.value_masks, vec![0]);
    assert!(style.writes.is_empty());
    assert_eq!(style.bound_nodes, 0);
    let paint = PaintState::new();
    assert!(paint.order_tracking);
    assert!(!paint.force_full_paint);
    assert_eq!(paint.visited, 0);
    assert_eq!(paint.order_epoch, 0);
    assert_eq!(paint.painted_structure_epoch, 0);
    assert!(paint.tail.is_empty());
}

#[test]
fn public_wake_surface_is_three_entries() {
    let mut app = app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("window").tree().root();
    assert!(app.request_frame(window).is_ok());
    assert!(app.request_repaint(window, LogicalRect::default()).is_ok());
    assert!(app.request_node_repaint(window, root).is_ok());
    assert!(app.request_frame(WindowId::for_test(999)).is_err());
}
