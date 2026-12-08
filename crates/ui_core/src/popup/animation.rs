use smallvec::SmallVec;

use crate::{
    app::App,
    interaction::Easing,
    math::LogicalPoint,
    node::tree::PopupTransform,
    popup::{
        POPUP_CLOSE_DURATION, POPUP_OPEN_DURATION, POPUP_SCALE_FROM, POPUP_SLIDE_DISTANCE,
        PopupAnimation, PopupAnimationKind, PopupAnimationState, PopupId, PopupState, Side,
    },
    window::WindowId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PopupAnimationTick {
    pub opening: bool,
    pub closing: bool,
    pub records: usize,
}

fn slide_origin(side: Side) -> LogicalPoint {
    let distance = POPUP_SLIDE_DISTANCE;
    match side {
        Side::Bottom => LogicalPoint::new(crate::math::px(0.0), distance),
        Side::Top => LogicalPoint::new(crate::math::px(0.0), -distance),
        Side::Right => LogicalPoint::new(distance, crate::math::px(0.0)),
        Side::Left => LogicalPoint::new(-distance, crate::math::px(0.0)),
    }
}

pub(crate) fn start_open(app: &mut App, window: WindowId, id: PopupId) {
    let now = app.frame_time();
    let reduce_motion = app.reduce_motion();
    let Some(target) = app.window_mut(window) else {
        return;
    };
    let Ok(entry) = target.popups().entry(id) else {
        return;
    };
    let node = entry.node;
    let animation = entry.animation;
    let fade_only = entry.is_fade_only();
    let side = entry.placement.side;
    let pivot = entry.paint_center();
    let offset = match animation {
        PopupAnimation::None | PopupAnimation::Fade | PopupAnimation::FadeScale => {
            LogicalPoint::ZERO
        }
        PopupAnimation::FadeSlide => {
            if fade_only {
                LogicalPoint::ZERO
            } else {
                slide_origin(side)
            }
        }
    };
    let scale = if animation == PopupAnimation::FadeScale && !fade_only {
        POPUP_SCALE_FROM
    } else {
        1.0
    };
    if animation == PopupAnimation::None || reduce_motion {
        let _ = target.popups_mut().set_state(id, PopupState::Open);
        target.tree_mut().set_popup_transform(node, None);
        return;
    }
    target.tree_mut().set_popup_transform(
        node,
        Some(PopupTransform {
            offset,
            opacity: 0.0,
            scale,
            pivot,
            blocked: false,
        }),
    );
    let _ = target.popups_mut().set_state(id, PopupState::Opening);
    target.popups_mut().push_animation(PopupAnimationState {
        id,
        kind: PopupAnimationKind::Opening,
        started: now,
        paint_offset: offset,
        opacity: 1.0,
        scale_from: scale,
        scale_to: 1.0,
    });
}

fn progress(state: &PopupAnimationState, now: std::time::Instant) -> f32 {
    let duration = match state.kind {
        PopupAnimationKind::Opening => POPUP_OPEN_DURATION,
        PopupAnimationKind::Closing => POPUP_CLOSE_DURATION,
    };
    let elapsed = now.saturating_duration_since(state.started);
    if duration.is_zero() {
        return 1.0;
    }
    (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

fn interpolate(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

pub(crate) fn tick(
    app: &mut App,
    window: WindowId,
    frame_time: std::time::Instant,
) -> PopupAnimationTick {
    let mut report = PopupAnimationTick::default();
    let Some(target) = app.window(window) else {
        return report;
    };
    if !target.popups().animating() {
        return report;
    }
    let now = frame_time;
    let reduce_motion = app.reduce_motion();
    let records: SmallVec<[PopupAnimationState; 8]> =
        target.popups().animations().iter().copied().collect();
    let mut finished_closing: SmallVec<[PopupId; 8]> = SmallVec::new();
    let mut finished_opening: SmallVec<[PopupId; 8]> = SmallVec::new();
    let mut damage: SmallVec<[crate::math::LogicalRect; 8]> = SmallVec::new();
    for record in records {
        report.records += 1;
        let Some(target) = app.window_mut(window) else {
            return report;
        };
        let Some((node, rect, pivot, state, previous)) =
            target.popups().entry(record.id).ok().map(|entry| {
                let rect = if entry.paint_rect.is_empty() {
                    entry.hit_rect
                } else {
                    entry.paint_rect
                };
                (
                    entry.node,
                    rect,
                    entry.paint_center(),
                    entry.state,
                    target.tree().popup_transform(entry.node),
                )
            })
        else {
            finished_closing.push(record.id);
            continue;
        };
        match record.kind {
            PopupAnimationKind::Opening => report.opening = true,
            PopupAnimationKind::Closing => report.closing = true,
        }
        let t = if reduce_motion {
            1.0
        } else {
            progress(&record, now)
        };
        let eased = Easing::EaseOutCubic.sample(t);
        let scale = interpolate(record.scale_from, record.scale_to, eased);
        let (offset, opacity, done) = match record.kind {
            PopupAnimationKind::Opening => {
                let offset = LogicalPoint::new(
                    crate::math::px(record.paint_offset.x.value() * (1.0 - eased)),
                    crate::math::px(record.paint_offset.y.value() * (1.0 - eased)),
                );
                (offset, eased, t >= 1.0)
            }
            PopupAnimationKind::Closing => (
                record.paint_offset,
                record.opacity * (1.0 - eased),
                t >= 1.0,
            ),
        };
        if !rect.is_empty() {
            if let Some(previous) = previous {
                damage.push(rect.translate(previous.offset));
            }
            damage.push(rect.translate(offset));
        }
        if done && record.kind == PopupAnimationKind::Closing {
            finished_closing.push(record.id);
            continue;
        }
        let next = if done {
            None
        } else {
            Some(PopupTransform {
                offset,
                opacity,
                scale,
                pivot,
                blocked: matches!(state, PopupState::Closing),
            })
        };
        if previous != next {
            target.tree_mut().set_popup_transform(node, next);
            target.tree_mut().mark_paint(node);
        }
        if let Ok(entry) = target.popups_mut().entry_mut(record.id) {
            entry.paint_offset = if done { LogicalPoint::ZERO } else { offset };
        }
        if done {
            let _ = target.popups_mut().set_state(record.id, PopupState::Open);
            finished_opening.push(record.id);
        }
    }
    for rect in damage {
        if let Some(target) = app.window_mut(window) {
            target.request_damage(rect);
        }
    }
    for id in finished_opening {
        let node = app
            .window(window)
            .and_then(|target| target.popups().entry(id).ok().map(|entry| entry.node));
        if let Some(target) = app.window_mut(window) {
            if let Some(node) = node {
                target.tree_mut().set_popup_transform(node, None);
                target.tree_mut().mark_paint(node);
            }
            target.popups_mut().remove_animation(id);
        }
    }
    for id in finished_closing {
        super::dismiss::finalize_close(app, window, id);
    }
    if app
        .window(window)
        .is_some_and(|target| target.popups().animating())
    {
        app.wake();
    }
    report
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::time::Duration;

    use crate::{
        math::{LogicalRect, px},
        node::builder::NodeBuilder,
        popup::{
            Anchor, FocusPolicy, POPUP_OPEN_DURATION, PlacementSpec, PopupAnimation, PopupId,
            PopupSpec, PopupState,
        },
        test_support::app::TestApp,
    };

    fn open_fade_popup(app: &mut TestApp) -> PopupId {
        let window = app.window_id();
        let mut spec = PopupSpec::new(
            Anchor::WindowRect(LogicalRect::new(px(100.0), px(100.0), px(60.0), px(20.0))),
            PlacementSpec::default(),
        );
        spec.animation = PopupAnimation::Fade;
        spec.focus = FocusPolicy::None;
        app.app_mut()
            .open_popup(
                window,
                spec,
                |app, window, node| {
                    let tree = app.window_mut(window).expect("window").tree_mut();
                    NodeBuilder::boxed()
                        .style(
                            crate::paint::style_builder::StyleBuilder::new()
                                .size(px(120.0), px(80.0))
                                .build(),
                        )
                        .build(tree, node)?;
                    Ok(())
                },
                None,
            )
            .expect("popup")
    }

    fn begin_frame_at(app: &mut TestApp, present_deadline: std::time::Instant) -> bool {
        let window = app.window_id();
        let period = Duration::from_millis(8);
        let clock = app
            .app()
            .window(window)
            .expect("window")
            .frame_clock()
            .clone();
        assert!(clock.request_frame());
        assert!(clock.note_vsync(present_deadline - period, period));
        app.app_mut()
            .begin_frame_tick()
            .expect("begin frame tick")
            .built
            > 0
    }

    #[test]
    fn popup_open_animation_samples_and_completes_at_the_present_deadline() {
        let mut app = TestApp::new();
        let id = open_fade_popup(&mut app);
        let window = app.window_id();
        let start = app.app().frame_time();
        let node = app
            .app()
            .popup_stack(window)
            .expect("stack")
            .entries
            .last()
            .expect("entry")
            .node;

        assert!(
            begin_frame_at(&mut app, start + POPUP_OPEN_DURATION / 2),
            "第一帧必须构建"
        );
        let transform = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .popup_transform(node)
            .expect("未完成的 popup 必须带开合变换");
        assert!(
            transform.opacity > 0.0 && transform.opacity < 1.0,
            "popup 中途透明度必须严格介于两端：{}",
            transform.opacity
        );
        assert_eq!(
            app.app().clock(),
            start,
            "popup 采样不得推进墙钟（时间源必须是 present_deadline）"
        );

        assert!(
            begin_frame_at(&mut app, start + POPUP_OPEN_DURATION),
            "完成帧必须构建"
        );
        assert!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .popup_transform(node)
                .is_none(),
            "到达 present_deadline == 动画时长时必须落到终态"
        );
        assert_eq!(app.app().popup_state(id), Some(PopupState::Open));
    }
}
