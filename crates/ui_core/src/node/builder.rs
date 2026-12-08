use std::sync::Arc;

use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    error::EngineError,
    event::{Action, ActionHandler},
    focus::behavior::FocusBehavior,
    layout::{LayoutOverride, MeasureFn, hit_test::HitShape},
    math::LogicalRect,
    node::{
        dependency::ReadCtx,
        id::NodeId,
        tree::{NodeKind, NodeSpec, NodeTree},
    },
    paint::{
        canvas::Canvas,
        geometry::GeometryId,
        style::{PaintSpec, Style, StylePatch},
    },
    text::{TextContent, TextStylePatch},
    text_edit::EditableSpec,
};

pub struct NodeBuilder {
    kind: NodeKind,
    style: Option<Style>,
    bind_style: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>>,
    measure: Option<MeasureFn>,
    hit_shape: Option<HitShape>,
    layout_override: Option<LayoutOverride>,
    bind_text: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>>,
    bind_canvas: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>>,
    editable: Option<EditableSpec>,
    paint: Option<PaintSpec>,
    debug_id: Option<SmolStr>,
    action: Option<Action>,
    secondary: Option<Action>,
    drag: Option<Action>,
    handlers: SmallVec<[(Action, ActionHandler); 2]>,
    a11y: Option<crate::a11y::A11yOverride>,
    bind_a11y: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>>,
    focus: FocusBehavior,
    focus_scope: Option<crate::focus::scope::FocusScopeSpec>,
    hit_focus_skip: crate::node::tree::HitFocusSkip,
}

impl Default for NodeBuilder {
    fn default() -> Self {
        Self::boxed()
    }
}

impl NodeBuilder {
    #[must_use]
    pub fn boxed() -> Self {
        Self {
            kind: NodeKind::Box,
            style: None,
            bind_style: None,
            measure: None,
            hit_shape: None,
            layout_override: None,
            bind_text: None,
            bind_canvas: None,
            editable: None,
            paint: None,
            debug_id: None,
            action: None,
            secondary: None,
            drag: None,
            handlers: SmallVec::new(),
            a11y: None,
            bind_a11y: None,
            focus: FocusBehavior::Never,
            focus_scope: None,
            hit_focus_skip: crate::node::tree::HitFocusSkip::None,
        }
    }

    #[must_use]
    pub fn a11y(mut self, a11y: crate::a11y::A11yOverride) -> Self {
        self.a11y = Some(a11y);
        self
    }

    #[must_use]
    pub fn bind_a11y(
        self,
        bind_a11y: impl Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch + 'static,
    ) -> Self {
        Self {
            bind_a11y: Some(Box::new(bind_a11y)),
            ..self
        }
    }

    #[must_use]
    pub fn focus(mut self, focus: FocusBehavior) -> Self {
        self.focus = focus;
        self
    }

    #[must_use]
    pub fn focus_scope(mut self, spec: crate::focus::scope::FocusScopeSpec) -> Self {
        self.focus_scope = Some(spec);
        self
    }

    #[must_use]
    pub fn hit_focus_skip(mut self, skip: crate::node::tree::HitFocusSkip) -> Self {
        self.hit_focus_skip = skip;
        self
    }

    #[must_use]
    pub fn on_click(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    #[must_use]
    pub fn on_secondary_click(mut self, action: Action) -> Self {
        self.secondary = Some(action);
        self
    }

    #[must_use]
    pub fn on_action_handler(
        mut self,
        action: Action,
        handler: impl FnMut(&mut crate::interaction::ActionCtx<'_>) + 'static,
    ) -> Self {
        let handler: ActionHandler = Box::new(handler);
        if let Some(slot) = self
            .handlers
            .iter_mut()
            .find(|(existing, _)| *existing == action)
        {
            slot.1 = handler;
        } else {
            self.handlers.push((action, handler));
        }
        self
    }

    #[must_use]
    pub fn on_drag(mut self, action: Action) -> Self {
        self.drag = Some(action);
        self
    }

    #[must_use]
    pub fn canvas(canvas: Canvas) -> Self {
        Self {
            kind: NodeKind::Canvas(Arc::new(canvas)),
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn geometry(geometry: GeometryId) -> Self {
        Self {
            kind: NodeKind::Geometry(geometry),
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn image(
        resource: crate::resources::ResourceId,
        fit: crate::node::image::ImageFit,
    ) -> Self {
        Self {
            kind: NodeKind::Image(Box::new(crate::node::image::ImageContent::new(
                crate::node::image::ImageSource::Ready(resource),
                fit,
            ))),
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn image_pending(
        pending: crate::resources::PendingResource,
        fit: crate::node::image::ImageFit,
    ) -> Self {
        Self {
            kind: NodeKind::Image(Box::new(crate::node::image::ImageContent::new(
                crate::node::image::ImageSource::Pending(pending),
                fit,
            ))),
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn image_modulation(mut self, modulation: crate::paint::color::Color) -> Self {
        if let NodeKind::Image(content) = &mut self.kind {
            content.set_modulation(modulation);
        }
        self
    }

    #[must_use]
    pub fn image_tint(mut self, tint: crate::node::image::ImageTint) -> Self {
        if let NodeKind::Image(content) = &mut self.kind {
            content.set_tint(tint);
        }
        self
    }

    #[must_use]
    pub fn text(text: impl Into<SmolStr>, style: TextStylePatch) -> Self {
        Self {
            kind: NodeKind::Text(Box::new(TextContent::new(text, style))),
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn editable_text(spec: EditableSpec) -> Self {
        let content = TextContent::new(SmolStr::new_static(""), spec.text_style.clone());
        Self {
            kind: NodeKind::Text(Box::new(content)),
            editable: Some(spec),
            focus: FocusBehavior::Tab,
            ..Self::boxed()
        }
    }

    #[must_use]
    pub fn inline_boxes(
        mut self,
        boxes: impl IntoIterator<Item = crate::text::InlineBoxSpec>,
    ) -> Self {
        if let NodeKind::Text(content) = &mut self.kind {
            content.inline_boxes = boxes.into_iter().collect();
        }
        self
    }

    #[must_use]
    pub fn runs(mut self, runs: impl IntoIterator<Item = crate::text::TextRun>) -> Self {
        if let NodeKind::Text(content) = &mut self.kind {
            content.set_runs(runs);
        }
        self
    }

    #[must_use]
    pub fn bind_text(self, bind_text: impl Fn(&mut ReadCtx<'_>) -> SmolStr + 'static) -> Self {
        Self {
            bind_text: Some(Box::new(bind_text)),
            ..self
        }
    }

    #[must_use]
    pub fn bind_canvas(self, bind_canvas: impl Fn(&mut ReadCtx<'_>) -> Canvas + 'static) -> Self {
        Self {
            bind_canvas: Some(Box::new(bind_canvas)),
            ..self
        }
    }

    #[must_use]
    pub fn style(mut self, style: Style) -> Self {
        self.style = Some(style);
        self
    }

    #[must_use]
    pub fn bind_style(self, bind_style: impl Fn(&mut ReadCtx<'_>) -> StylePatch + 'static) -> Self {
        Self {
            bind_style: Some(Box::new(bind_style)),
            ..self
        }
    }

    #[must_use]
    pub fn measure(mut self, measure: MeasureFn) -> Self {
        self.measure = Some(measure);
        self
    }

    #[must_use]
    pub fn hit_shape(mut self, hit_shape: HitShape) -> Self {
        self.hit_shape = Some(hit_shape);
        self
    }

    #[must_use]
    pub fn layout_override(mut self, rect: LogicalRect) -> Self {
        self.style
            .get_or_insert_with(Style::default)
            .position(taffy::style::Position::Absolute);
        self.layout_override = Some(LayoutOverride::new(rect));
        self
    }

    #[must_use]
    pub fn paint(self, paint: PaintSpec) -> Self {
        Self {
            paint: Some(paint),
            ..self
        }
    }

    #[must_use]
    pub fn id(self, id: impl Into<SmolStr>) -> Self {
        Self {
            debug_id: Some(id.into()),
            ..self
        }
    }

    pub fn build(self, tree: &mut NodeTree, parent: NodeId) -> Result<NodeId, EngineError> {
        let parent_node = tree.get(parent)?;
        debug_assert!(
            !(parent_node.kind_tag().is_leaf() || parent_node.layout_override().is_some()),
            "leaf nodes cannot have children: canvas/geometry/override nodes do not lay out \
             children, so the subtree would never produce layout boxes or pixels"
        );
        if self.editable.is_some() && self.bind_text.is_some() {
            return Err(EngineError::NodeSpecInvalid {
                parent,
                detail: SmolStr::new_static(
                    "editable text nodes own their display mirror; bind_text would overwrite it",
                ),
            });
        }
        if self.bind_canvas.is_some() && !matches!(&self.kind, NodeKind::Canvas(_)) {
            return Err(EngineError::NodeSpecInvalid {
                parent,
                detail: SmolStr::new_static(
                    "bind_canvas needs a canvas node; set_canvas only replaces canvas node content",
                ),
            });
        }
        let mut spec = NodeSpec::new(self.kind, self.style, self.bind_style);
        if let Some(measure) = self.measure {
            spec = spec.with_measure(measure);
        }
        if let Some(hit_shape) = self.hit_shape {
            spec = spec.with_hit_shape(hit_shape);
        }
        if let Some(layout_override) = self.layout_override {
            spec = spec.with_layout_override(layout_override);
        }
        if let Some(bind_text) = self.bind_text {
            spec = spec.with_bind_text(bind_text);
        }
        if let Some(bind_canvas) = self.bind_canvas {
            spec = spec.with_bind_canvas(bind_canvas);
        }
        if let Some(editable) = self.editable {
            spec = spec.with_editable(editable);
        }
        if let Some(paint) = self.paint {
            spec = spec.with_paint(paint);
        }
        if let Some(debug_id) = self.debug_id {
            spec = spec.with_debug_id(debug_id);
        }
        if let Some(action) = self.action {
            spec = spec.with_action(action);
        }
        if let Some(secondary) = self.secondary {
            spec = spec.with_secondary(secondary);
        }
        if let Some(drag) = self.drag {
            spec = spec.with_drag(drag);
        }
        if !self.handlers.is_empty() {
            spec = spec.with_handlers(self.handlers);
        }
        if let Some(a11y) = self.a11y {
            spec = spec.with_a11y(a11y);
        }
        if let Some(bind_a11y) = self.bind_a11y {
            spec = spec.with_bind_a11y(bind_a11y);
        }
        if self.focus != FocusBehavior::Never {
            spec = spec.with_focus(self.focus);
        }
        if let Some(focus_scope) = self.focus_scope {
            spec = spec.with_focus_scope(focus_scope);
        }
        if self.hit_focus_skip != crate::node::tree::HitFocusSkip::None {
            spec = spec.with_hit_focus_skip(self.hit_focus_skip);
        }
        tree.insert_child(parent, spec)
    }
}

#[cfg(test)]
mod tests {
    use super::NodeBuilder;
    use crate::{
        error::EngineError,
        layout::{LayoutOverride, hit_test::HitShape},
        math::{LogicalPoint, LogicalRect, px},
        node::{
            dirty::DirtyFlags,
            tree::{NodeKind, NodeTree},
        },
        paint::{
            canvas::Canvas,
            geometry::GeometryId,
            style::{Clip, Style, StylePatch},
        },
    };

    #[test]
    fn build_boxed_sets_kind_and_style() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let style = Style::default();

        let node = NodeBuilder::boxed()
            .style(style.clone())
            .build(&mut tree, root)
            .expect("挂载成功");

        assert_eq!(tree.get(node).expect("存在").kind(), &NodeKind::Box);
        assert_eq!(tree.get(node).expect("存在").style(), &style);
        assert_eq!(
            tree.get(node).expect("存在").style_patch(),
            &StylePatch::default()
        );
    }

    #[test]
    fn build_canvas_and_geometry_kinds() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let bounds = LogicalRect::new(px(1.0), px(2.0), px(30.0), px(40.0));

        let canvas = NodeBuilder::canvas(Canvas::new(bounds))
            .build(&mut tree, root)
            .expect("挂载成功");
        let geometry = NodeBuilder::geometry(GeometryId::for_test(2, 5))
            .build(&mut tree, root)
            .expect("挂载成功");

        match tree.get(canvas).expect("存在").kind() {
            NodeKind::Canvas(output) => assert_eq!(output.bounds(), bounds),
            other => panic!("expected Canvas, got {other:?}"),
        }
        match tree.get(geometry).expect("存在").kind() {
            NodeKind::Geometry(id) => assert_eq!(*id, GeometryId::for_test(2, 5)),
            other => panic!("expected Geometry, got {other:?}"),
        }
        assert!(tree.get(canvas).expect("存在").kind_tag().is_leaf());
        assert!(tree.get(geometry).expect("存在").kind_tag().is_leaf());
    }

    #[test]
    fn build_image_sets_kind_and_needs_measure() {
        use crate::{
            node::image::{ImageFit, ImageSource},
            resources::ResourceId,
        };

        let mut tree = NodeTree::new();
        let root = tree.root();
        let resource = ResourceId::for_test(3, 2);
        let node = NodeBuilder::image(resource, ImageFit::Cover)
            .image_modulation(crate::paint::color::Color::BLACK)
            .build(&mut tree, root)
            .expect("挂载成功");

        let target = tree.get(node).expect("存在");
        match target.kind() {
            NodeKind::Image(content) => {
                assert_eq!(content.source(), ImageSource::Ready(resource));
                assert_eq!(content.fit(), ImageFit::Cover);
                assert_eq!(content.modulation(), crate::paint::color::Color::BLACK);
                assert_eq!(
                    content.intrinsic(),
                    None,
                    "内在尺寸由 App::refresh_images 在布局前解析"
                );
            }
            other => panic!("expected Image, got {other:?}"),
        }
        assert!(target.kind_tag().is_leaf(), "图片是叶子节点");
        assert!(
            tree.measure_of(node.into()).is_none(),
            "builder 不伪造与资源不一致的尺寸"
        );
    }

    #[test]
    fn build_image_pending_stores_the_pending_handle() {
        use crate::{
            node::image::{ImageFit, ImageSource},
            resources::PendingResource,
        };

        let mut tree = NodeTree::new();
        let root = tree.root();
        let pending = PendingResource::for_test(7, 4);
        let node = NodeBuilder::image_pending(pending, ImageFit::Contain)
            .build(&mut tree, root)
            .expect("挂载成功");

        match tree.get(node).expect("存在").kind() {
            NodeKind::Image(content) => {
                assert_eq!(content.source(), ImageSource::Pending(pending));
                assert_eq!(content.fit(), ImageFit::Contain);
                assert_eq!(content.source().resource(), None, "Pending 没有就绪句柄");
            }
            other => panic!("expected Image, got {other:?}"),
        }
    }

    #[test]
    fn image_modulation_is_ignored_on_non_image_nodes() {
        use crate::paint::color::Color;

        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .image_modulation(Color::BLACK)
            .build(&mut tree, root)
            .expect("挂载成功");
        assert_eq!(tree.get(node).expect("存在").kind(), &NodeKind::Box);
    }

    #[test]
    fn image_tint_defaults_to_fixed_and_the_builder_can_follow_the_foreground() {
        use crate::{
            node::image::{ImageFit, ImageTint},
            resources::ResourceId,
        };

        let mut tree = NodeTree::new();
        let root = tree.root();
        let resource = ResourceId::for_test(5, 1);
        let fixed = NodeBuilder::image(resource, ImageFit::Fill)
            .build(&mut tree, root)
            .expect("挂载成功");
        let follow = NodeBuilder::image(resource, ImageFit::Fill)
            .image_tint(ImageTint::FollowForeground)
            .build(&mut tree, root)
            .expect("挂载成功");

        let tint_of = |node| match tree.get(node).expect("存在").kind() {
            NodeKind::Image(content) => content.tint(),
            other => panic!("expected Image, got {other:?}"),
        };
        assert_eq!(
            tint_of(fixed),
            ImageTint::Fixed,
            "默认 Fixed：不误染头像/品牌图"
        );
        assert_eq!(tint_of(follow), ImageTint::FollowForeground);
    }

    #[test]
    fn build_stale_parent_is_error() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let doomed = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("挂载成功");
        tree.remove(doomed).expect("卸载成功");
        let before = tree.len();

        let error = NodeBuilder::boxed()
            .build(&mut tree, doomed)
            .expect_err("陈旧父必须失败");

        assert!(matches!(
            error,
            EngineError::StaleNode { node } if node == doomed
        ));
        assert_eq!(tree.len(), before, "失败不得留下孤儿节点");
    }

    #[test]
    fn build_stores_bind_style() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .bind_style(|_cx| StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            })
            .build(&mut tree, root)
            .expect("挂载成功");

        assert!(
            tree.get(node)
                .expect("存在")
                .dirty()
                .contains(DirtyFlags::PAINT),
            "带 bind_style 的节点必须待求值"
        );
        assert!(
            tree.take_bind_style(node).is_some(),
            "闭包必须存进了节点（求值面见 app.rs 的 refresh_styles 用例）"
        );
        assert_eq!(
            tree.get(node).expect("存在").style_patch(),
            &StylePatch::default(),
            "build 不预求值"
        );
    }

    #[test]
    fn build_canvas_stores_bind_canvas_and_marks_bind() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(4.0),
            px(4.0),
        )))
        .bind_canvas(|cx| {
            let _ = cx.frame_time();
            Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)))
        })
        .build(&mut tree, root)
        .expect("挂载成功");

        assert!(
            tree.get(node)
                .expect("存在")
                .dirty()
                .contains(DirtyFlags::BIND_CANVAS),
            "带 bind_canvas 的节点必须待求值"
        );
        assert!(
            tree.take_bind_canvas(node).is_some(),
            "闭包必须存进节点（求值面见 style_pass 用例）"
        );
    }

    #[test]
    fn bind_canvas_requires_a_canvas_node() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let error = NodeBuilder::boxed()
            .bind_canvas(|_cx| Canvas::default())
            .build(&mut tree, root)
            .expect_err("bind_canvas 只能挂在 canvas 节点上");
        assert!(matches!(error, EngineError::NodeSpecInvalid { .. }));
        assert_eq!(tree.children(root).len(), 0, "非法节点不得挂载");
    }

    #[test]
    fn builder_default_is_box() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::default()
            .build(&mut tree, root)
            .expect("挂载成功");

        assert_eq!(tree.get(node).expect("存在").kind(), &NodeKind::Box);
        assert_eq!(
            tree.get(node).expect("存在").style(),
            &Style::default(),
            "default == boxed()"
        );
    }

    #[test]
    fn layout_override_forces_absolute_and_stores_rect() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let rect = LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0));

        let node = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(rect)
        .build(&mut tree, root)
        .expect("挂载成功");

        let node = tree.get(node).expect("存在");
        assert_eq!(
            node.style().inner().position,
            taffy::style::Position::Absolute,
            "override 语义要求出流"
        );
        assert_eq!(node.layout_override(), Some(LayoutOverride::new(rect)));
        assert_eq!(node.style().clip, Clip::None);
        let _ = LogicalPoint::ZERO;
    }

    #[test]
    fn measure_and_hit_shape_are_stored() {
        use std::cell::Cell;

        let mut tree = NodeTree::new();
        let root = tree.root();
        let calls = std::rc::Rc::new(Cell::new(0usize));
        let counter = calls;

        let node = NodeBuilder::boxed()
            .measure(Box::new(move |_known, _available| {
                counter.set(counter.get() + 1);
                crate::math::LogicalSize::new(px(10.0), px(10.0))
            }))
            .hit_shape(HitShape::custom(|point: LogicalPoint| point.x < px(5.0)))
            .build(&mut tree, root)
            .expect("挂载成功");

        assert!(
            tree.measure_of(node.into()).is_some(),
            "measure 必须存进节点"
        );
        let shape = tree
            .get(node)
            .expect("存在")
            .hit_shape()
            .expect("hit_shape 必须存进节点");
        assert!(shape.contains(LogicalPoint::new(px(1.0), px(1.0))));
        assert!(!shape.contains(LogicalPoint::new(px(6.0), px(1.0))));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "leaf nodes cannot have children")]
    fn leaf_parent_is_debug_assert() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(4.0),
            px(4.0),
        )))
        .build(&mut tree, root)
        .expect("挂载成功");

        let _ = NodeBuilder::boxed().build(&mut tree, canvas);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "leaf nodes cannot have children")]
    fn override_parent_is_debug_assert() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let pane = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
            .build(&mut tree, root)
            .expect("挂载成功");

        let _ = NodeBuilder::boxed().build(&mut tree, pane);
    }

    #[test]
    fn text_builder_sets_kind_content_and_no_measure() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::text("label", crate::text::TextStylePatch::new(px(13.0)))
            .build(&mut tree, root)
            .expect("挂载成功");

        match tree.get(node).expect("存在").kind() {
            NodeKind::Text(content) => {
                assert_eq!(content.text, "label");
                assert_eq!(content.style.size, Some(px(13.0)));
            }
            other => panic!("expected Text, got {other:?}"),
        }
        assert!(
            tree.measure_of(node.into()).is_none(),
            "text() 不伪造 measure：首次形状由 App::refresh_text 注入"
        );
        assert_eq!(
            tree.text_measured_size(node),
            Some(crate::math::LogicalSize::ZERO),
            "未 shape 前的尺寸记录是 0"
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "leaf nodes cannot have children")]
    fn text_parent_is_debug_assert() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let text = NodeBuilder::text("x", crate::text::TextStylePatch::default())
            .build(&mut tree, root)
            .expect("挂载成功");

        let _ = NodeBuilder::boxed().build(&mut tree, text);
    }

    #[test]
    fn bind_text_keeps_the_text_kind_and_marks_paint() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::text("", crate::text::TextStylePatch::default())
            .bind_text(|_cx| smol_str::SmolStr::new_static("dynamic"))
            .build(&mut tree, root)
            .expect("挂载成功");

        assert!(tree.get(node).expect("存在").kind_tag().is_leaf());
        assert!(
            tree.take_bind_text(node).is_some(),
            "bind_text 必须存进节点"
        );
        assert!(
            tree.get(node)
                .expect("存在")
                .dirty()
                .contains(DirtyFlags::PAINT),
            "带 bind_text 的节点必须待求值"
        );
    }
}
