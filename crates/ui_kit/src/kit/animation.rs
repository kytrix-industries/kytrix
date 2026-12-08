use std::time::Duration;

use crate::theme::components::ComponentTokens;

#[must_use]
pub fn animation_tick() -> Duration {
    ComponentTokens::standard().animation_tick
}

#[must_use]
pub fn popup_should_render(opened: bool, progress: f32) -> bool {
    opened || progress > 0.0
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui_core::{
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{LogicalRect, px},
        node::builder::NodeBuilder,
        paint::{color::Color, style::PaintSpec},
    };

    use super::{animation_tick, popup_should_render};
    use crate::kit::test_support::test_app;

    #[test]
    fn the_animation_tick_is_the_themed_legacy_interval() {
        assert_eq!(animation_tick(), Duration::from_millis(150));
    }

    #[test]
    fn the_truth_table_matches_the_legacy_intent() {
        assert!(!popup_should_render(false, 0.0));
        assert!(popup_should_render(false, 0.001));
        assert!(popup_should_render(false, 1.0));
        assert!(popup_should_render(true, 0.0));
        assert!(popup_should_render(true, 1.0));
        assert!(!popup_should_render(false, f32::NAN));
    }

    #[test]
    fn the_engine_animation_clock_drives_the_opacity_target() {
        let mut app = test_app();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("窗口").tree_mut(),
                root,
            )
            .expect("节点");
        let _ = app.drain().expect("首帧");
        let spec = AnimationSpec::Tween {
            duration: Duration::from_millis(100),
            easing: Easing::Linear,
        };
        app.app_mut()
            .animate(window, node, AnimationTarget::Opacity(0.2), spec)
            .expect("注册动画");
        assert!(app.app().animations_running(window), "动画已注册");

        app.advance(Duration::from_millis(150));
        let _ = app.drain().expect("动画帧");
        assert!(!app.app().animations_running(window), "动画结束即停帧");
    }
}
