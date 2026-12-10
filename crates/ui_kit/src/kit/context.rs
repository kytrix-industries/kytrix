use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use smol_str::SmolStr;
use ui_core::{
    animation::{AnimationHandle, Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    chart::ChartContent,
    color::{Color, ColorSpace},
    math::LogicalPx,
    resources::ImageContent,
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::{TextContent, TextStyle},
    tree::{ChartNodeId, FocusPolicy, ImageNodeId, NodeId, NodeKind, TextNodeId},
};

use crate::theme::{SurfaceRole, TextRole, Theme};

static NEXT_TEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_CHART_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_IMAGE_ID: AtomicU32 = AtomicU32::new(1);

pub struct UiContext<'a> {
    pub window: &'a mut Window,
    pub theme: Arc<Theme>,
}

impl<'a> UiContext<'a> {
    pub fn new(window: &'a mut Window, theme: Arc<Theme>) -> Self {
        window.clear_color = theme.palette.canvas;
        window
            .timeline
            .set_reduce_motion(theme.config.reduce_motion);
        Self { window, theme }
    }

    pub fn root(&self) -> NodeId {
        self.window.tree.root()
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn alloc_text_id() -> TextNodeId {
        TextNodeId(NEXT_TEXT_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn alloc_chart_id() -> ChartNodeId {
        ChartNodeId(NEXT_CHART_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn alloc_image_id() -> ImageNodeId {
        ImageNodeId(NEXT_IMAGE_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn mount_box(
        &mut self,
        parent: NodeId,
        layout: LayoutStyle,
        visual: VisualStyle,
    ) -> NodeId {
        self.window.mark_scene_dirty();
        self.window
            .tree
            .create_node(parent, NodeKind::Box, Arc::new(layout), Arc::new(visual))
            .expect("mount_box requires live non-leaf parent")
    }

    pub fn mount_surface(
        &mut self,
        parent: NodeId,
        role: SurfaceRole,
        layout: LayoutStyle,
    ) -> NodeId {
        let visual = self.theme.surface_visual(role);
        self.mount_box(parent, layout, visual)
    }

    pub fn mount_text(
        &mut self,
        parent: NodeId,
        text: impl Into<SmolStr>,
        role: TextRole,
        color: Color,
        layout: LayoutStyle,
    ) -> NodeId {
        let style = self.theme.text_style(role, color);
        self.mount_text_styled(parent, text, style, layout)
    }

    pub fn mount_text_styled(
        &mut self,
        parent: NodeId,
        text: impl Into<SmolStr>,
        style: TextStyle,
        layout: LayoutStyle,
    ) -> NodeId {
        let node = self
            .window
            .tree
            .create_node(
                parent,
                NodeKind::Text(Self::alloc_text_id()),
                Arc::new(layout),
                VisualStyle::default_arc(),
            )
            .expect("mount_text requires live non-leaf parent");
        self.window
            .texts
            .set(node, TextContent::styled(text, style));
        self.window.mark_scene_dirty();
        node
    }

    pub fn mount_chart(
        &mut self,
        parent: NodeId,
        content: ChartContent,
        layout: LayoutStyle,
    ) -> NodeId {
        let node = self
            .window
            .tree
            .create_node(
                parent,
                NodeKind::Chart(Self::alloc_chart_id()),
                Arc::new(layout),
                VisualStyle::default_arc(),
            )
            .expect("mount_chart requires live non-leaf parent");
        self.window.charts.set(node, content);
        self.window.mark_scene_dirty();
        node
    }

    pub fn mount_image(
        &mut self,
        parent: NodeId,
        content: ImageContent,
        layout: LayoutStyle,
        radius: LogicalPx,
    ) -> NodeId {
        let mut visual = VisualStyle::default();
        if radius.value() > 0.0 {
            visual = visual.with_radius(radius);
        }
        let node = self
            .window
            .tree
            .create_node(
                parent,
                NodeKind::Image(Self::alloc_image_id()),
                Arc::new(layout),
                Arc::new(visual),
            )
            .expect("mount_image requires live non-leaf parent");
        self.window.images.set(node, content);
        self.window.mark_scene_dirty();
        node
    }

    pub fn set_a11y(
        &mut self,
        node: NodeId,
        role: accesskit::Role,
        label: impl Into<SmolStr>,
        value: Option<SmolStr>,
    ) {
        self.set_a11y_smol(node, role, label.into(), value);
    }

    fn set_a11y_smol(
        &mut self,
        node: NodeId,
        role: accesskit::Role,
        label: SmolStr,
        value: Option<SmolStr>,
    ) {
        if let Ok(rare) = self.window.tree.rare_mut(node) {
            rare.a11y_role = Some(role);
            rare.a11y_label = Some(label);
            rare.a11y_value = value;
        }
    }

    pub fn set_focusable(&mut self, node: NodeId, policy: FocusPolicy) {
        if let Ok(rare) = self.window.tree.rare_mut(node) {
            rare.focus_policy = policy;
        }
    }

    pub fn set_cursor(&mut self, node: NodeId, cursor: Cursor) {
        let _ = self.window.tree.set_inherited_patch(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(cursor),
                ..Default::default()
            },
        );
    }

    pub fn set_enabled(&mut self, node: NodeId, enabled: bool) {
        let _ = self.window.tree.set_inherited_patch(
            node,
            InheritedPatch {
                enabled: InheritValue::Value(enabled),
                pointer_events: InheritValue::Value(enabled),
                ..Default::default()
            },
        );
    }

    pub fn set_z_index(&mut self, node: NodeId, z_index: i32) {
        if let Ok(rare) = self.window.tree.rare_mut(node) {
            rare.z_index = z_index;
        }
    }

    pub fn trigger_tick_flash(&mut self, node: NodeId, positive: bool) -> AnimationHandle {
        let peak = self.theme.market_color(positive).with_opacity(0.28);
        let rest = Color::TRANSPARENT;
        self.window.timeline.start_color(
            Some(node),
            PropertyKind::Fill,
            peak,
            rest,
            ColorSpace::Oklab,
            0.42,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        )
    }

    pub fn animate_fill(
        &mut self,
        node: NodeId,
        from: Color,
        to: Color,
        duration_s: f64,
    ) -> AnimationHandle {
        self.window.timeline.start_color(
            Some(node),
            PropertyKind::Fill,
            from,
            to,
            ColorSpace::Oklab,
            duration_s,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        )
    }

    pub fn animate_spring_scalar(
        &mut self,
        node: NodeId,
        property: PropertyKind,
        from: f32,
        to: f32,
    ) -> AnimationHandle {
        self.window.timeline.start_scalar(
            Some(node),
            property,
            from,
            to,
            TransitionCurve::Spring(self.theme.motion.switch_spring),
            0.0,
        )
    }

    pub fn animate_infinite_spin(&mut self, node: NodeId) -> AnimationHandle {
        self.window.timeline.start_scalar(
            Some(node),
            PropertyKind::Rotate,
            0.0,
            std::f32::consts::TAU,
            TransitionCurve::Timed {
                duration_s: self.theme.motion.spinner_period_s,
                easing: Easing::Linear,
                repeat: RepeatMode::Infinite,
            },
            0.0,
        )
    }

    pub fn animate_pulse_opacity(
        &mut self,
        node: NodeId,
        low: f32,
        high: f32,
        period_s: f64,
    ) -> AnimationHandle {
        self.window.timeline.start_scalar(
            Some(node),
            PropertyKind::Opacity,
            low,
            high,
            TransitionCurve::Timed {
                duration_s: period_s,
                easing: Easing::EaseInOut,
                repeat: RepeatMode::InfinitePingPong,
            },
            0.0,
        )
    }
}
