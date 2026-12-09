pub mod motion;
pub mod spring;
pub mod timeline;

pub use motion::{GpuMotionSlot, MotionTable};
pub use spring::{AnalyticSpring, SpringConfig, SpringSample};
pub use timeline::{
    AnimationHandle, AnimationTimeline, AnimationValue, CompletedAnimation, Easing,
    NodeMotionSnapshot, PropertyKind, RepeatMode, TransitionCurve,
};
