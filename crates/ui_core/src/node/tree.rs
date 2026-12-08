mod arena;
mod children;
mod content;
mod dirty;
mod image;
mod layout;
mod paint;
mod paint_traits;
pub mod style;
mod subscribers;
#[cfg(test)]
mod tests;
mod traverse;

#[cfg(feature = "test-support")]
use std::cell::RefCell;
#[cfg(test)]
use std::rc::Rc;
use std::{fmt, sync::Arc};

use smallvec::SmallVec;
use smol_str::SmolStr;

pub(crate) use self::{children::ChildRange, paint_traits::PaintTraits};
use self::{children::ChildrenArena, content::TextSlot, layout::LayoutStats};
#[cfg(test)]
pub(crate) use self::{dirty::DirtyState, paint::PaintState};
pub(crate) use crate::node::id::NodeSlot;
#[cfg(test)]
use crate::text::ShapedLine;
use crate::{
    error::EngineError,
    event::Action,
    focus::{
        behavior::{FocusBehavior, FocusDelegate},
        scope::{FocusScopeSpec, ScopeSlot, ScopeState},
    },
    interaction::{
        InteractionState, InteractionSubscription, NodeInteraction, ScrollSlot, VirtualSlot,
    },
    layout::{
        Axis, LayoutOverride, LayoutReport, MeasureFn,
        hit_test::{HitResult, HitShape},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Transform, Vec2},
    node::{
        dependency::{BindChannel, ReadCtx},
        dirty::DirtyFlags,
        id::{Arena, NodeId},
        image::ImageContent,
        signal::SignalId,
    },
    paint::{
        canvas::Canvas,
        extent::PaintedExtent,
        geometry::GeometryId,
        scene::{ChunkId, ChunkStore, RenderSlot},
        style::{Clip, PaintSpec, Style, StylePatch},
    },
    resources::ResourceId,
    text::TextContent,
    text_edit::{EditableSpec, EditableText},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ColorPatchSlot {
    pub palette_slot: u32,
    pub generation: u32,
}

impl ColorPatchSlot {
    pub(crate) const NONE: Self = Self {
        palette_slot: 0,
        generation: 0,
    };

    #[must_use]
    pub(crate) const fn is_none(self) -> bool {
        self.palette_slot == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MaxSize {
    pub width: Option<LogicalPx>,
    pub height: Option<LogicalPx>,
}

impl MaxSize {
    #[must_use]
    pub fn width(width: LogicalPx) -> Self {
        Self {
            width: Some(width),
            height: None,
        }
    }

    #[must_use]
    pub fn height(height: LogicalPx) -> Self {
        Self {
            width: None,
            height: Some(height),
        }
    }

    #[must_use]
    pub fn both(width: LogicalPx, height: LogicalPx) -> Self {
        Self {
            width: Some(width),
            height: Some(height),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HitFocusSkip {
    #[default]
    None,
    Container,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutBox {
    pub bounds: LogicalRect,
    pub border: LogicalEdges,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind {
    Box,
    Canvas(Arc<Canvas>),
    Geometry(GeometryId),
    Text(Box<TextContent>),
    Image(Box<ImageContent>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeKindTag {
    Box,
    Canvas,
    Geometry,
    Text,
    Image,
}

impl NodeKindTag {
    fn of(kind: &NodeKind) -> Self {
        match kind {
            NodeKind::Box => Self::Box,
            NodeKind::Canvas(_) => Self::Canvas,
            NodeKind::Geometry(_) => Self::Geometry,
            NodeKind::Text(_) => Self::Text,
            NodeKind::Image(_) => Self::Image,
        }
    }

    #[must_use]
    pub(crate) fn is_leaf(self) -> bool {
        !matches!(self, Self::Box)
    }

    #[must_use]
    pub(crate) fn is_canvas(self) -> bool {
        matches!(self, Self::Canvas)
    }

    #[must_use]
    pub(crate) fn is_geometry(self) -> bool {
        matches!(self, Self::Geometry)
    }

    #[must_use]
    pub(crate) fn is_text(self) -> bool {
        matches!(self, Self::Text)
    }

    #[must_use]
    pub(crate) fn is_image(self) -> bool {
        matches!(self, Self::Image)
    }
}

impl NodeKind {
    #[must_use]
    pub(crate) fn text(&self) -> Option<&TextContent> {
        match self {
            Self::Text(content) => Some(content),
            _ => None,
        }
    }

    #[must_use]
    pub(crate) fn image(&self) -> Option<&ImageContent> {
        match self {
            Self::Image(content) => Some(content),
            _ => None,
        }
    }
}

pub(crate) fn popup_root_style() -> crate::paint::style::Style {
    crate::paint::style_builder::StyleBuilder::new()
        .absolute()
        .left(crate::math::px(0.0))
        .top(crate::math::px(0.0))
        .size(crate::math::px(0.0), crate::math::px(0.0))
        .build()
}

pub(crate) struct NodeSpec {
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
    handlers: smallvec::SmallVec<[(Action, crate::event::ActionHandler); 2]>,
    a11y: Option<crate::a11y::A11yOverride>,
    bind_a11y: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>>,
    focus: FocusBehavior,
    focus_scope: Option<FocusScopeSpec>,
    hit_focus_skip: HitFocusSkip,
}

static EMPTY_STYLE_PATCH: StylePatch = StylePatch {
    background: None,
    foreground: None,
    border: None,
    opacity: None,
    visible: None,
    enabled: None,
    pointer_events: None,
    cursor: None,
    focus_ring: None,
    text: crate::text::TextStylePatch {
        size: None,
        weight: None,
        slant: None,
        line_height: None,
        letter_spacing: None,
        color: None,
        alignment: None,
        wrap: None,
        direction: None,
        overflow: None,
        max_lines: None,
        extras: None,
    },
    inherit: crate::style::computed::FieldMask::empty(),
};

std::thread_local! {
    static DEFAULT_STYLE: &'static Style = Box::leak(Box::new(Style::default()));
    static BOX_KIND: &'static NodeKind = Box::leak(Box::new(NodeKind::Box));
}

fn default_style() -> &'static Style {
    DEFAULT_STYLE.with(|style| *style)
}

fn box_kind() -> &'static NodeKind {
    BOX_KIND.with(|kind| *kind)
}

enum StyleRef {
    Default,
    Owned(Box<Style>),
}

impl StyleRef {
    fn new(style: Style) -> Self {
        if style == *default_style() {
            Self::Default
        } else {
            Self::Owned(Box::new(style))
        }
    }

    fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }

    fn get(&self) -> &Style {
        match self {
            Self::Default => default_style(),
            Self::Owned(style) => style,
        }
    }

    fn get_mut(&mut self) -> &mut Style {
        if self.is_default() {
            *self = Self::Owned(Box::new(default_style().clone()));
        }
        let Self::Owned(style) = self else {
            unreachable!("copy-on-write always leaves an owned style")
        };
        style
    }
}

struct NodeAux {
    style_patch: Option<Box<StylePatch>>,
    bind_style: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>>,
    measure: Option<MeasureFn>,
    hit_shape: Option<Box<HitShape>>,
    layout_override: Option<LayoutOverride>,
    focus: FocusBehavior,
    paint: Option<PaintSpec>,
    content_offset: LogicalPoint,
    text_bind: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>>,
    canvas_bind: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>>,
    canvas_bind_bounds: Option<LogicalRect>,
    text_measured_size: LogicalSize,
    text_content_width: LogicalPx,
    canvas_generation: u32,
    damage: LogicalRect,
    deps: Option<Box<BindDeps>>,
    channel_interactions: [InteractionSubscription; 4],
    interaction: Option<Box<NodeInteraction>>,
    chunk_offset: LogicalPoint,
}

#[derive(Default)]
pub(crate) struct BindDeps {
    style: SmallVec<[SignalId; 8]>,
    text: SmallVec<[SignalId; 8]>,
    a11y: SmallVec<[SignalId; 8]>,
    canvas: SmallVec<[SignalId; 8]>,
}

impl BindDeps {
    pub(crate) fn channel(&self, channel: BindChannel) -> &[SignalId] {
        match channel {
            BindChannel::Style => &self.style,
            BindChannel::Text => &self.text,
            BindChannel::A11y => &self.a11y,
            BindChannel::Canvas => &self.canvas,
        }
    }

    pub(crate) fn set(&mut self, channel: BindChannel, deps: SmallVec<[SignalId; 8]>) {
        match channel {
            BindChannel::Style => self.style = deps,
            BindChannel::Text => self.text = deps,
            BindChannel::A11y => self.a11y = deps,
            BindChannel::Canvas => self.canvas = deps,
        }
    }
}

impl Default for NodeAux {
    fn default() -> Self {
        Self {
            style_patch: None,
            bind_style: None,
            measure: None,
            hit_shape: None,
            layout_override: None,
            focus: FocusBehavior::Never,
            paint: None,
            content_offset: LogicalPoint::ZERO,
            text_bind: None,
            canvas_bind: None,
            canvas_bind_bounds: None,
            text_measured_size: LogicalSize::ZERO,
            text_content_width: LogicalPx::ZERO,
            canvas_generation: 0,
            damage: LogicalRect::default(),
            deps: None,
            channel_interactions: [InteractionSubscription::EMPTY; 4],
            interaction: None,
            chunk_offset: LogicalPoint::ZERO,
        }
    }
}

struct NodeCold {
    kind: NodeKind,
    style: StyleRef,
    aux: Option<Box<NodeAux>>,
    local_border: LogicalEdges,
}

impl NodeCold {
    fn style(&self) -> &Style {
        self.style.get()
    }

    fn style_mut(&mut self) -> &mut Style {
        self.style.get_mut()
    }

    fn aux_mut(&mut self) -> &mut NodeAux {
        self.aux
            .get_or_insert_with(|| Box::new(NodeAux::default()))
            .as_mut()
    }
}

impl Default for NodeCold {
    fn default() -> Self {
        Self {
            kind: NodeKind::Box,
            style: StyleRef::Default,
            aux: None,
            local_border: LogicalEdges::ZERO,
        }
    }
}

pub struct Node {
    parent: NodeSlot,
    children: ChildRange,
    kind: NodeKindTag,
    dirty: DirtyFlags,
    paint_cache: bool,
    effect_intent: bool,
    cleanup_queued: bool,
    laid_out_epoch: u32,
    layout: LayoutBox,
    local: LogicalRect,
    cold: Option<Box<NodeCold>>,
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Node")
            .field("parent", &self.parent)
            .field("children", &self.children)
            .field("kind", self.kind())
            .field("style", self.style())
            .field("style_patch", self.style_patch())
            .field("bind_style", &self.bind_style().map(|_| "<closure>"))
            .field("measure", &self.measure().map(|_| "<closure>"))
            .field("hit_shape", &self.hit_shape())
            .field("layout_override", &self.layout_override())
            .field("paint", &self.paint_spec())
            .field("content_offset", &self.content_offset())
            .field("text_bind", &self.text_bind().map(|_| "<closure>"))
            .field("text_measured_size", &self.text_measured_size())
            .field("text_content_width", &self.text_content_width())
            .field("layout", &self.layout)
            .field("local", &self.local)
            .field("local_border", &self.local_border())
            .field("laid_out_epoch", &self.laid_out_epoch)
            .field("damage", &self.damage())
            .field(
                "bind_deps",
                &self.aux().and_then(|aux| aux.deps.as_deref()).is_some(),
            )
            .field("dirty", &self.dirty)
            .field("interaction", &self.interaction())
            .field("chunk_offset", &self.chunk_offset())
            .finish()
    }
}

impl Node {
    fn cold(&self) -> Option<&NodeCold> {
        self.cold.as_deref()
    }

    fn cold_mut(&mut self) -> &mut NodeCold {
        debug_assert!(
            self.cold.is_some() || self.kind == NodeKindTag::Box,
            "只有 Box 节点可以在无冷数据时新建 NodeCold"
        );
        self.cold
            .get_or_insert_with(|| Box::new(NodeCold::default()))
            .as_mut()
    }

    fn aux(&self) -> Option<&NodeAux> {
        self.cold().and_then(|cold| cold.aux.as_deref())
    }

    fn aux_mut(&mut self) -> &mut NodeAux {
        self.cold_mut().aux_mut()
    }

    fn aux_update(&mut self) -> Option<&mut NodeAux> {
        self.cold.as_mut().and_then(|cold| cold.aux.as_deref_mut())
    }

    #[must_use]
    pub fn kind(&self) -> &NodeKind {
        match self.cold() {
            Some(cold) => &cold.kind,
            None => box_kind(),
        }
    }

    fn kind_mut(&mut self) -> Option<&mut NodeKind> {
        self.cold.as_mut().map(|cold| &mut cold.kind)
    }

    #[must_use]
    pub(crate) fn kind_tag(&self) -> NodeKindTag {
        self.kind
    }

    #[must_use]
    pub(crate) fn canvas(&self) -> Option<&Arc<Canvas>> {
        match self.kind() {
            NodeKind::Canvas(canvas) => Some(canvas),
            _ => None,
        }
    }

    #[must_use]
    pub(crate) fn canvas_generation(&self) -> u32 {
        self.aux().map_or(0, |aux| aux.canvas_generation)
    }

    pub(crate) fn bump_canvas_generation(&mut self) {
        let aux = self.aux_mut();
        aux.canvas_generation = aux.canvas_generation.saturating_add(1);
    }

    #[must_use]
    pub fn style(&self) -> &Style {
        match self.cold() {
            Some(cold) => cold.style(),
            None => default_style(),
        }
    }

    #[must_use]
    pub(crate) fn style_mut(&mut self) -> &mut Style {
        self.cold_mut().style_mut()
    }

    #[must_use]
    pub(crate) fn focus(&self) -> FocusBehavior {
        self.aux().map_or(FocusBehavior::Never, |aux| aux.focus)
    }

    #[must_use]
    pub(crate) fn focus_delegate(&self) -> Option<FocusDelegate> {
        self.interaction().and_then(|slot| slot.focus_delegate)
    }

    #[must_use]
    pub(crate) fn focus_scope(&self) -> Option<ScopeState> {
        self.interaction().and_then(|slot| slot.scope)
    }

    #[must_use]
    pub fn style_patch(&self) -> &StylePatch {
        self.aux()
            .and_then(|aux| aux.style_patch.as_deref())
            .unwrap_or(&EMPTY_STYLE_PATCH)
    }

    pub(crate) fn set_style_patch(&mut self, patch: StylePatch) {
        let aux = self.aux_mut();
        match &mut aux.style_patch {
            Some(existing) => **existing = patch,
            None => aux.style_patch = Some(Box::new(patch)),
        }
    }

    #[must_use]
    pub fn dirty(&self) -> DirtyFlags {
        self.dirty
    }

    #[must_use]
    pub(crate) fn paint_cache(&self) -> bool {
        self.paint_cache
    }

    pub(crate) fn set_paint_cache(&mut self, reusable: bool) {
        self.paint_cache = reusable;
    }

    #[must_use]
    pub(crate) fn effect_intent(&self) -> bool {
        self.effect_intent
    }

    pub(crate) fn set_effect_intent(&mut self, intent: bool) {
        self.effect_intent = intent;
    }

    #[must_use]
    pub(crate) fn damage_cleanup_queued(&self) -> bool {
        self.cleanup_queued
    }

    pub(crate) fn set_damage_cleanup_queued(&mut self, queued: bool) {
        self.cleanup_queued = queued;
    }

    #[must_use]
    pub(crate) fn parent_slot(&self) -> NodeSlot {
        self.parent
    }

    #[must_use]
    pub(crate) fn local_border(&self) -> LogicalEdges {
        self.cold()
            .map_or(LogicalEdges::ZERO, |cold| cold.local_border)
    }

    pub(crate) fn set_local_border(&mut self, border: LogicalEdges) {
        if border == LogicalEdges::ZERO && self.cold.is_none() {
            return;
        }
        self.cold_mut().local_border = border;
    }

    #[must_use]
    pub fn damage(&self) -> LogicalRect {
        self.aux()
            .map_or_else(LogicalRect::default, |aux| aux.damage)
    }

    pub(crate) fn set_damage(&mut self, damage: LogicalRect) {
        if damage == LogicalRect::default() && self.aux().is_none() {
            return;
        }
        self.aux_mut().damage = damage;
    }

    #[must_use]
    pub fn layout(&self) -> LayoutBox {
        self.layout
    }

    #[must_use]
    pub fn clip(&self) -> Clip {
        self.style().clip
    }

    #[must_use]
    pub fn hit_shape(&self) -> Option<&HitShape> {
        self.aux().and_then(|aux| aux.hit_shape.as_deref())
    }

    #[must_use]
    pub fn layout_override(&self) -> Option<LayoutOverride> {
        self.aux().and_then(|aux| aux.layout_override)
    }

    pub(crate) fn set_layout_override(&mut self, layout_override: Option<LayoutOverride>) {
        if layout_override.is_none() && self.aux().is_none() {
            return;
        }
        self.aux_mut().layout_override = layout_override;
    }

    #[must_use]
    pub(crate) fn paint_spec(&self) -> Option<&PaintSpec> {
        self.aux().and_then(|aux| aux.paint.as_ref())
    }

    #[must_use]
    pub(crate) fn measure(&self) -> Option<&MeasureFn> {
        self.aux().and_then(|aux| aux.measure.as_ref())
    }

    pub(crate) fn set_measure(&mut self, measure: MeasureFn) {
        self.aux_mut().measure = Some(measure);
    }

    #[must_use]
    pub(crate) fn bind_style(&self) -> Option<&dyn Fn(&mut ReadCtx<'_>) -> StylePatch> {
        self.aux().and_then(|aux| aux.bind_style.as_deref())
    }

    pub(crate) fn take_bind_style(
        &mut self,
    ) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>> {
        self.aux_update().and_then(|aux| aux.bind_style.take())
    }

    pub(crate) fn set_bind_style(
        &mut self,
        bind_style: Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>,
    ) {
        self.aux_mut().bind_style = Some(bind_style);
    }

    #[must_use]
    pub(crate) fn text_bind(&self) -> Option<&dyn Fn(&mut ReadCtx<'_>) -> SmolStr> {
        self.aux().and_then(|aux| aux.text_bind.as_deref())
    }

    pub(crate) fn take_text_bind(&mut self) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>> {
        self.aux_update().and_then(|aux| aux.text_bind.take())
    }

    pub(crate) fn set_text_bind(&mut self, text_bind: Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>) {
        self.aux_mut().text_bind = Some(text_bind);
    }

    #[must_use]
    pub(crate) fn canvas_bind(&self) -> Option<&dyn Fn(&mut ReadCtx<'_>) -> Canvas> {
        self.aux().and_then(|aux| aux.canvas_bind.as_deref())
    }

    pub(crate) fn take_canvas_bind(&mut self) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>> {
        self.aux_update().and_then(|aux| aux.canvas_bind.take())
    }

    pub(crate) fn set_canvas_bind(&mut self, canvas_bind: Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>) {
        self.aux_mut().canvas_bind = Some(canvas_bind);
    }

    #[must_use]
    pub(crate) fn canvas_bind_bounds(&self) -> Option<LogicalRect> {
        self.aux().and_then(|aux| aux.canvas_bind_bounds)
    }

    pub(crate) fn set_canvas_bind_bounds(&mut self, bounds: LogicalRect) {
        self.aux_mut().canvas_bind_bounds = Some(bounds);
    }

    pub(crate) fn take_canvas_bind_bounds(&mut self) -> Option<LogicalRect> {
        self.aux_update()
            .and_then(|aux| aux.canvas_bind_bounds.take())
    }

    #[must_use]
    pub(crate) fn content_offset(&self) -> LogicalPoint {
        self.aux()
            .map_or(LogicalPoint::ZERO, |aux| aux.content_offset)
    }

    pub(crate) fn set_content_offset(&mut self, offset: LogicalPoint) {
        if offset == LogicalPoint::ZERO && self.aux().is_none() {
            return;
        }
        self.aux_mut().content_offset = offset;
    }

    #[must_use]
    pub(crate) fn text_measured_size(&self) -> LogicalSize {
        self.aux()
            .map_or(LogicalSize::ZERO, |aux| aux.text_measured_size)
    }

    pub(crate) fn set_text_measured_size(&mut self, size: LogicalSize) {
        if size == LogicalSize::ZERO && self.aux().is_none() {
            return;
        }
        self.aux_mut().text_measured_size = size;
    }

    #[must_use]
    pub(crate) fn text_content_width(&self) -> LogicalPx {
        self.aux()
            .map_or(LogicalPx::ZERO, |aux| aux.text_content_width)
    }

    pub(crate) fn set_text_content_width(&mut self, width: LogicalPx) {
        if width == LogicalPx::ZERO && self.aux().is_none() {
            return;
        }
        self.aux_mut().text_content_width = width;
    }

    #[must_use]
    pub(crate) fn channel_deps(&self, channel: BindChannel) -> Option<&[SignalId]> {
        let deps = self.aux().and_then(|aux| aux.deps.as_deref())?;
        let slice = deps.channel(channel);
        (!slice.is_empty()).then_some(slice)
    }

    pub(crate) fn set_channel_deps(&mut self, channel: BindChannel, deps: SmallVec<[SignalId; 8]>) {
        if deps.is_empty() && self.aux().is_none() {
            return;
        }
        let aux = self.aux_mut();
        match &mut aux.deps {
            Some(existing) => existing.set(channel, deps),
            None => {
                let mut bind_deps = BindDeps::default();
                bind_deps.set(channel, deps);
                aux.deps = Some(Box::new(bind_deps));
            }
        }
    }

    pub(crate) fn take_raw_deps(self) -> Option<BindDeps> {
        self.cold
            .and_then(|cold| cold.aux)
            .and_then(|aux| aux.deps)
            .map(|deps| *deps)
    }

    #[must_use]
    pub(crate) fn channel_interactions(&self) -> [InteractionSubscription; 4] {
        self.aux()
            .map_or([InteractionSubscription::EMPTY; 4], |aux| {
                aux.channel_interactions
            })
    }

    pub(crate) fn set_channel_interaction(
        &mut self,
        channel: BindChannel,
        subscription: InteractionSubscription,
    ) {
        self.aux_mut().channel_interactions[channel.index()] = subscription;
    }

    #[must_use]
    pub(crate) fn interaction_union(&self) -> InteractionSubscription {
        self.channel_interactions().into_iter().fold(
            InteractionSubscription::EMPTY,
            InteractionSubscription::union,
        )
    }

    #[must_use]
    pub(crate) fn interaction(&self) -> Option<&NodeInteraction> {
        self.aux().and_then(|aux| aux.interaction.as_deref())
    }

    pub(crate) fn interaction_mut(&mut self) -> Option<&mut NodeInteraction> {
        self.aux_update()
            .and_then(|aux| aux.interaction.as_deref_mut())
    }

    pub(crate) fn ensure_interaction(&mut self) -> &mut NodeInteraction {
        self.aux_mut()
            .interaction
            .get_or_insert_with(|| Box::new(NodeInteraction::new()))
            .as_mut()
    }

    #[must_use]
    pub(crate) fn chunk_offset(&self) -> LogicalPoint {
        self.aux()
            .map_or(LogicalPoint::ZERO, |aux| aux.chunk_offset)
    }

    pub(crate) fn set_chunk_offset(&mut self, offset: LogicalPoint) {
        if offset == LogicalPoint::ZERO && self.aux().is_none() {
            return;
        }
        self.aux_mut().chunk_offset = offset;
    }

    fn accumulate_damage(&mut self) {
        let damage = self.damage().union(self.layout.bounds);
        self.set_damage(damage);
    }
}

pub(crate) struct PaintNodeState {
    pub visible: Option<bool>,
    pub display_none: bool,
    pub reusable: bool,
    pub chunk_head: Option<ChunkId>,
    pub origin: LogicalPoint,

    pub geometry: Option<GeometryId>,
    pub children_range: ChildRange,
    pub clip: Option<(LogicalRect, [LogicalPx; 4])>,
    pub scroll: Option<LogicalPoint>,
    pub opacity: f32,
    pub alpha_local: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BakedGeometryChunk {
    pub revision: u64,
    pub bounds: LogicalRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PopupTransform {
    pub offset: LogicalPoint,
    pub opacity: f32,
    pub scale: f32,
    pub pivot: LogicalPoint,
    pub blocked: bool,
}

impl PopupTransform {
    #[must_use]
    pub(crate) fn paint_scale(self) -> f32 {
        if self.scale.is_finite() {
            self.scale.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerScale {
    pub transform: crate::render::chain::TransformId,
    pub pivot: LogicalPoint,
    pub bounds: LogicalRect,
}

impl LayerScale {
    pub(crate) fn composite_box(self, scale: Vec2, translate: LogicalPoint) -> LogicalRect {
        self.bounds
            .scaled_about(self.pivot, scale)
            .translate(translate)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintCounters {
    pub visited_nodes: usize,
    pub order_rebuilds: u64,
    pub order_splice_roots: usize,
    pub full_frames: u64,
    pub incremental_frames: u64,
}

pub struct NodeTree {
    arena: Arena<Node>,
    root: NodeId,
    pub render_slots: Vec<RenderSlot>,
    pub chunks: ChunkStore,
    chains: crate::render::chain::ChainStore,
    child_arena: ChildrenArena,
    window: Option<crate::window::WindowId>,
    hit_test_skips: std::cell::Cell<u64>,
    layout_cache: Vec<taffy::Cache>,
    layout_styles: Vec<Option<Box<taffy::Style<SmolStr>>>>,
    layout_scale: crate::math::DevicePixelRatio,
    text_slots: Vec<Option<TextSlot>>,
    editable_slots: Vec<Option<Box<EditableText>>>,
    debug_ids: Vec<Option<SmolStr>>,
    painted_extents: Vec<Option<PaintedExtent>>,
    paint_traits: Vec<PaintTraits>,
    layer_upgrades: SmallVec<[NodeId; 2]>,
    #[cfg(feature = "test-support")]
    popup_scale_baking: bool,
    paint_scales: Vec<(f32, LogicalPoint)>,
    chunk_origins: Vec<Option<LogicalPoint>>,
    popup_pointer_transparent: Vec<bool>,
    subtree_bounds: Vec<LogicalRect>,
    a11y_slots: Vec<Option<Box<crate::a11y::tree::NodeA11y>>>,
    images_need_refresh: bool,
    image_nodes: Vec<NodeId>,
    canvas_nodes: Vec<NodeId>,
    text_nodes: Vec<NodeId>,
    dirty: dirty::DirtyState,
    interaction_subscribers: ahash::HashMap<InteractionState, SmallVec<[NodeSlot; 4]>>,
    interaction_subscription: Vec<InteractionSubscription>,
    scroll_containers: Vec<NodeId>,
    virtual_containers: Vec<NodeId>,
    virtual_keys: ahash::HashMap<NodeId, Vec<u64>>,
    #[cfg(any(test, feature = "test-support"))]
    virtual_rewindow_calls: usize,
    text_dirty: content::TextDirtyQueue,
    text_layout_dirty: content::TextDirtyQueue,
    text_edit_ranges: ahash::HashMap<NodeId, core::ops::Range<usize>>,
    removed_chunks: Vec<ChunkId>,
    hoisted: ahash::HashMap<NodeId, SmallVec<[NodeId; 2]>>,
    layout_epoch: u32,
    layout_stats: LayoutStats,
    invalid_measure: Option<EngineError>,
    geometry_damage_escalation: bool,
    geometry_transforms: ahash::HashMap<NodeId, Transform>,
    geometry_chunks: ahash::HashMap<NodeId, SmallVec<[BakedGeometryChunk; 2]>>,
    geometry_bindings: ahash::HashMap<GeometryId, SmallVec<[NodeId; 1]>>,
    paint: paint::PaintState,
    scroll_slot_of: Vec<u32>,
    color_patch_slots: Vec<ColorPatchSlot>,
    structure_epoch: u32,
    scroll_reg_epoch: u32,
    layers: crate::render::layer::LayerTable,
    retired_scopes: SmallVec<[(NodeId, ScopeState); 4]>,
    a11y_focus: Option<NodeId>,
    popup_root: Option<NodeId>,
    style: style::StyleState,
    #[cfg(feature = "test-support")]
    scanned: RefCell<ahash::HashSet<NodeId>>,
}

impl Default for NodeTree {
    fn default() -> Self {
        Self::new()
    }
}

impl NodeTree {
    #[must_use]
    pub fn new() -> Self {
        arena::new()
    }
    #[must_use]
    pub(crate) fn chains(&self) -> &crate::render::chain::ChainStore {
        &self.chains
    }
    pub(crate) fn chains_mut(&mut self) -> &mut crate::render::chain::ChainStore {
        &mut self.chains
    }
    pub(crate) fn layers_mut(&mut self) -> &mut crate::render::layer::LayerTable {
        &mut self.layers
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn layers(&self) -> &crate::render::layer::LayerTable {
        &self.layers
    }
    pub(crate) fn layer_parts(
        &mut self,
    ) -> (
        &mut crate::render::layer::LayerTable,
        &mut crate::render::chain::ChainStore,
        &crate::paint::scene::ChunkStore,
    ) {
        (&mut self.layers, &mut self.chains, &self.chunks)
    }
    #[must_use]
    pub(crate) fn paint_traits_at(&self, index: usize) -> &PaintTraits {
        paint_traits::at(self, index)
    }
    pub(crate) fn paint_traits_at_mut(&mut self, index: usize) -> &mut PaintTraits {
        paint_traits::at_mut(self, index)
    }
    #[must_use]
    pub(crate) fn animated_opacity_at(&self, index: usize) -> f32 {
        paint_traits::opacity_at(self, index)
    }
    #[must_use]
    pub(crate) fn animated_fill_at(&self, index: usize) -> Option<crate::paint::color::Color> {
        paint_traits::fill_at(self, index)
    }
    #[must_use]
    pub(crate) fn animated_border_at(&self, index: usize) -> Option<crate::paint::color::Color> {
        paint_traits::border_at(self, index)
    }
    #[must_use]
    pub(crate) fn animated_foreground_at(
        &self,
        index: usize,
    ) -> Option<crate::paint::color::Color> {
        paint_traits::foreground_at(self, index)
    }
    pub(crate) fn set_animated_opacity(&mut self, node: NodeId, opacity: f32) {
        paint_traits::set_opacity(self, node, opacity);
    }
    pub(crate) fn set_animated_fill(
        &mut self,
        node: NodeId,
        fill: Option<crate::paint::color::Color>,
    ) {
        paint_traits::set_fill(self, node, fill);
    }
    pub(crate) fn set_animated_border(
        &mut self,
        node: NodeId,
        border: Option<crate::paint::color::Color>,
    ) {
        paint_traits::set_border(self, node, border);
    }
    pub(crate) fn set_animated_foreground(
        &mut self,
        node: NodeId,
        foreground: Option<crate::paint::color::Color>,
    ) {
        paint_traits::set_foreground(self, node, foreground);
    }
    #[must_use]
    pub(crate) fn animated_translate_at(&self, index: usize) -> LogicalPoint {
        paint_traits::translate_at(self, index)
    }
    pub(crate) fn set_animated_translate(&mut self, node: NodeId, translate: LogicalPoint) -> bool {
        paint_traits::set_translate(self, node, translate)
    }
    #[must_use]
    pub(crate) fn animated_scale_at(&self, index: usize) -> Vec2 {
        paint_traits::scale_at(self, index)
    }
    pub(crate) fn set_animated_scale(&mut self, node: NodeId, scale: Vec2) -> bool {
        paint_traits::set_scale(self, node, scale)
    }
    #[must_use]
    pub(crate) fn animated_rotation_at(&self, index: usize) -> f32 {
        paint_traits::rotation_at(self, index)
    }
    pub(crate) fn set_animated_rotation(&mut self, node: NodeId, rotation: f32) -> bool {
        paint_traits::set_rotation(self, node, rotation)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn animated_rotation(&self, node: NodeId) -> f32 {
        self.animated_rotation_at(node.index() as usize)
    }
    #[must_use]
    pub(crate) fn layer_scale(&self, node: NodeId) -> Option<LayerScale> {
        paint_traits::layer_scale(self, node)
    }
    pub(crate) fn set_layer_scale(&mut self, node: NodeId, value: Option<LayerScale>) {
        paint_traits::set_layer_scale(self, node, value);
    }
    pub(crate) fn install_popup_root(&mut self) -> NodeId {
        arena::install_popup_root(self)
    }
    #[must_use]
    pub fn root(&self) -> NodeId {
        arena::root(self)
    }
    pub(crate) fn bind_window(&mut self, window: crate::window::WindowId) {
        arena::bind_window(self, window)
    }
    #[must_use]
    pub(crate) fn window(&self) -> Option<crate::window::WindowId> {
        self.window
    }
    #[must_use]
    pub(crate) fn text_dirty_pending(&self, node: NodeId) -> bool {
        content::text_dirty_pending(self, node)
    }

    pub fn get(&self, node: NodeId) -> Result<&Node, EngineError> {
        arena::get(self, node)
    }
    #[must_use]
    pub fn id(&self, node: NodeId) -> NodeId {
        self.id_at(NodeSlot::from_index(node.index()))
            .filter(|canonical| canonical.generation() == node.generation())
            .unwrap_or(node)
    }
    #[must_use]
    pub(crate) fn id_at(&self, slot: NodeSlot) -> Option<NodeId> {
        self.arena.key_at(slot.index())
    }
    #[must_use]
    pub(crate) fn id_of_slot(&self, slot: NodeSlot) -> NodeId {
        self.id_at(slot)
            .expect("NodeSlot 必须指向存活节点（arena 代际表）")
    }
    #[must_use]
    pub(crate) fn root_slot(&self) -> NodeSlot {
        NodeSlot::from_index(self.root.index())
    }
    #[must_use]
    #[cfg(test)]
    pub(crate) fn interaction_subscription(&self, node: NodeId) -> InteractionSubscription {
        subscribers::subscription(self, node)
    }
    #[must_use]
    pub(crate) fn subscribed_to(&self, node: NodeId, state: InteractionState) -> bool {
        subscribers::subscribed_to(self, node, state)
    }
    #[must_use]
    pub(crate) fn interaction_subscribers(&self, state: InteractionState) -> &[NodeSlot] {
        subscribers::subscribers(self, state)
    }
    #[must_use]
    #[cfg(test)]
    pub(crate) fn interaction_subscriber_count(&self, state: InteractionState) -> usize {
        subscribers::subscriber_count(self, state)
    }
    #[must_use]
    #[cfg(test)]
    pub(crate) fn interaction_subscriber_total(&self) -> usize {
        subscribers::total_subscribers(self)
    }
    #[must_use]
    pub(crate) fn composite_eligible(&self, node: NodeId) -> bool {
        !self.children(node).is_empty()
            && self.get(node).is_ok_and(|target| {
                !matches!(target.kind(), NodeKind::Canvas(_) | NodeKind::Geometry(_))
            })
    }
    pub(crate) fn request_layer_upgrade(&mut self, node: NodeId) {
        if !self.layer_upgrades.contains(&node) {
            self.layer_upgrades.push(node);
        }
    }
    pub(crate) fn take_layer_upgrades(&mut self) -> SmallVec<[NodeId; 2]> {
        let upgrades = std::mem::take(&mut self.layer_upgrades);
        upgrades
            .into_iter()
            .filter(|node| self.get(*node).is_ok())
            .collect()
    }
    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn popup_scale_baking(&self) -> bool {
        self.popup_scale_baking
    }
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn set_popup_scale_baking(&mut self, bake: bool) {
        self.popup_scale_baking = bake;
        self.force_full_paint();
    }
    pub(crate) fn note_damage(&mut self, node: NodeId, damage: LogicalRect) -> bool {
        dirty::note_damage(self, node, damage)
    }
    #[must_use]
    pub(crate) fn children(&self, node: NodeId) -> &[NodeSlot] {
        self.arena
            .get(node)
            .map_or(&[], |target| self.child_arena.slice(target.children))
    }
    #[must_use]
    pub(crate) fn children_slot(&self, slot: NodeSlot) -> &[NodeSlot] {
        self.arena
            .get_at(slot.index())
            .map_or(&[], |target| self.child_arena.slice(target.children))
    }
    #[must_use]
    pub fn child_count(&self, node: NodeId) -> usize {
        self.children(node).len()
    }
    #[must_use]
    pub(crate) fn child_count_slot(&self, slot: NodeSlot) -> usize {
        self.children_slot(slot).len()
    }
    #[must_use]
    pub(crate) fn child_range_slice(&self, range: ChildRange) -> &[NodeSlot] {
        self.child_arena.slice(range)
    }
    #[must_use]
    pub fn child_at(&self, node: NodeId, index: usize) -> Option<NodeId> {
        self.children(node)
            .get(index)
            .copied()
            .map(|slot| self.id_of_slot(slot))
    }
    pub fn children_ids(&self, node: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.children(node)
            .iter()
            .map(|slot| self.id_of_slot(*slot))
    }
    #[must_use]
    pub(crate) fn parent_slot(&self, node: NodeId) -> Option<NodeSlot> {
        let slot = self.arena.get(node)?.parent_slot();
        (!slot.is_none()).then_some(slot)
    }
    #[must_use]
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        Some(self.id_of_slot(self.parent_slot(node)?))
    }
    pub(crate) fn push_child(&mut self, parent: NodeId, child: NodeId) {
        self.compact_children_if_needed();
        let NodeTree {
            arena, child_arena, ..
        } = self;
        if let Some(node) = arena.get_mut(parent) {
            child_arena.push(&mut node.children, child.into());
        }
    }
    pub(crate) fn insert_child_at(&mut self, parent: NodeId, index: usize, child: NodeId) {
        self.compact_children_if_needed();
        let NodeTree {
            arena, child_arena, ..
        } = self;
        if let Some(node) = arena.get_mut(parent) {
            child_arena.insert(&mut node.children, index, child.into());
        }
    }
    pub(crate) fn detach_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        let NodeTree {
            arena, child_arena, ..
        } = self;
        let Some(node) = arena.get_mut(parent) else {
            return false;
        };
        child_arena.remove(&mut node.children, child.into())
    }
    pub(crate) fn replace_children(&mut self, parent: NodeId, order: &[NodeId]) {
        self.compact_children_if_needed();
        let slots: Vec<NodeSlot> = order.iter().map(|child| NodeSlot::from(*child)).collect();
        let NodeTree {
            arena, child_arena, ..
        } = self;
        if let Some(node) = arena.get_mut(parent) {
            child_arena.replace(&mut node.children, &slots);
        }
    }
    pub(crate) fn release_children(&mut self, node: NodeId) {
        let NodeTree {
            arena, child_arena, ..
        } = self;
        if let Some(target) = arena.get_mut(node) {
            child_arena.release(&mut target.children);
        }
    }
    pub(crate) fn compact_children_if_needed(&mut self) {
        if !self.child_arena.needs_compaction() {
            return;
        }
        let NodeTree {
            arena, child_arena, ..
        } = self;
        child_arena.compact(arena.values_mut().map(|node| &mut node.children));
    }
    pub(crate) fn insert_child(
        &mut self,
        parent: NodeId,
        spec: NodeSpec,
    ) -> Result<NodeId, EngineError> {
        arena::insert_child(self, parent, spec)
    }
    pub fn set_focus_delegate(
        &mut self,
        host: NodeId,
        delegate: FocusDelegate,
    ) -> Result<(), EngineError> {
        arena::set_focus_delegate(self, host, delegate)
    }
    pub(crate) fn set_scope_slot(&mut self, node: NodeId, slot: ScopeSlot) -> bool {
        arena::set_scope_slot(self, node, slot)
    }
    pub(crate) fn take_retired_scopes(&mut self) -> SmallVec<[(NodeId, ScopeState); 4]> {
        std::mem::take(&mut self.retired_scopes)
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn retired_scope_count(&self) -> usize {
        self.retired_scopes.len()
    }
    #[must_use]
    pub(crate) fn a11y_focus_declaration(&self) -> Option<NodeId> {
        self.a11y_focus
    }
    pub(crate) fn set_a11y_focus_declaration(&mut self, node: Option<NodeId>) {
        self.a11y_focus = node;
    }
    #[must_use]
    pub(crate) fn order_epoch(&self) -> u32 {
        self.paint.order_epoch
    }
    pub(crate) fn remove(
        &mut self,
        node: NodeId,
    ) -> Result<
        Vec<(
            NodeId,
            crate::node::dependency::BindChannel,
            SmallVec<[SignalId; 8]>,
        )>,
        EngineError,
    > {
        let removed = arena::remove(self, node)?;
        if self
            .a11y_focus
            .is_some_and(|focus| self.get(focus).is_err())
        {
            self.a11y_focus = None;
        }
        Ok(removed)
    }
    #[must_use]
    pub fn debug_id(&self, node: NodeId) -> Option<&str> {
        arena::debug_id(self, node)
    }
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), EngineError> {
        arena::append_child(self, parent, child)
    }
    #[must_use]
    pub fn len(&self) -> usize {
        arena::len(self)
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() <= 1
    }

    pub(crate) fn for_each_dfs(&self, visit: impl FnMut(NodeId)) {
        traverse::for_each_dfs(self, visit)
    }
    #[must_use]
    pub(crate) fn dfs_ids(&self) -> Vec<NodeId> {
        traverse::dfs_ids(self)
    }
    pub(crate) fn for_each_subtree(&self, root: NodeId, visit: impl FnMut(NodeId)) {
        traverse::for_each_subtree(self, root, visit)
    }
    #[must_use]
    pub(crate) fn is_effectively_visible(&self, node: NodeId) -> bool {
        traverse::is_effectively_visible(self, node)
    }
    #[must_use]
    pub(crate) fn is_effectively_interactive(&self, node: NodeId) -> bool {
        content::is_effectively_interactive(self, node)
    }
    pub(crate) fn note_hit_test_skip(&self) {
        content::note_hit_test_skip(self)
    }
    #[must_use]
    pub fn hit_test_skips(&self) -> u64 {
        content::hit_test_skips(self)
    }
    pub fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        traverse::is_ancestor(self, ancestor, node)
    }
    pub(crate) fn hoisted_clear(&mut self, node: NodeId) {
        traverse::hoisted_clear(self, node)
    }
    pub(crate) fn hoisted_push(&mut self, node: NodeId, hoisted: &[NodeId]) {
        traverse::hoisted_push(self, node, hoisted)
    }
    pub(crate) fn note_scroll_container(&mut self, node: NodeId) {
        traverse::note_scroll_container(self, node)
    }
    pub(crate) fn note_virtual_container(&mut self, node: NodeId) {
        traverse::note_virtual_container(self, node)
    }
    #[must_use]
    pub(crate) fn scroll_containers(&self) -> &[NodeId] {
        &self.scroll_containers
    }
    #[must_use]
    pub(crate) fn virtual_containers(&self) -> &[NodeId] {
        &self.virtual_containers
    }
    #[must_use]
    pub(crate) fn virtual_keys(&self, node: NodeId) -> Option<&[u64]> {
        self.virtual_keys.get(&node).map(Vec::as_slice)
    }
    pub(crate) fn set_virtual_keys(&mut self, node: NodeId, keys: Vec<u64>) {
        if keys.is_empty() {
            self.virtual_keys.remove(&node);
        } else {
            self.virtual_keys.insert(node, keys);
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn note_virtual_rewindow(&mut self) {
        self.virtual_rewindow_calls = self.virtual_rewindow_calls.saturating_add(1);
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn virtual_rewindow_calls(&self) -> usize {
        self.virtual_rewindow_calls
    }

    #[cfg(feature = "hud")]
    pub(crate) fn pin_tail_child(&mut self, node: NodeId) {
        arena::pin_tail_child(self, node)
    }

    pub fn reorder_children(
        &mut self,
        parent: NodeId,
        order: &[NodeId],
    ) -> Result<(), EngineError> {
        arena::reorder_children(self, parent, order)
    }

    pub fn set_max_size(&mut self, node: NodeId, max: MaxSize) -> Result<(), EngineError> {
        layout::set_max_size(self, node, max)
    }

    #[must_use]
    pub(crate) fn hit_focus_skip(&self, node: NodeId) -> HitFocusSkip {
        self.interaction(node)
            .map_or(HitFocusSkip::None, |slot| slot.hit_focus_skip)
    }

    #[must_use]
    pub(crate) fn visual_map(&self, node: NodeId) -> Option<crate::layout::hit_test::VisualMap> {
        let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            chain.push(current);
            cursor = self.parent(current);
        }
        let mut visual = crate::layout::hit_test::VisualMap::IDENTITY;
        for current in chain.iter().rev().copied() {
            if let Some(layer) = self.layer_scale(current) {
                let scale = self.chains().palettes().transform_scale(layer.transform);
                let translate = self.animated_translate_at(current.index() as usize);
                visual = visual.then_inner(scale, layer.pivot, translate)?;
            }
            if current != node {
                let mut delta = LogicalPoint::ZERO;
                if let Some(transform) = self.popup_transform(current) {
                    delta += transform.offset;
                }
                if let Some(slot) = self.scroll_slot(current) {
                    delta -= slot.offset;
                }
                visual = visual.then_translation(delta)?;
            }
        }
        Some(visual)
    }

    #[must_use]
    pub(crate) fn node_screen_rect(&self, node: NodeId) -> Option<LogicalRect> {
        let target = self.get(node).ok()?;
        self.node_screen_rect_for(node, target.layout().bounds)
    }

    #[must_use]
    pub(crate) fn node_screen_rect_for(
        &self,
        node: NodeId,
        content: LogicalRect,
    ) -> Option<LogicalRect> {
        let visual = self.visual_map(node)?;
        let content = if self.layer_scale(node).is_some() {
            content
        } else {
            let translate = self.animated_translate_at(node.index() as usize);
            let scale = self.animated_scale_at(node.index() as usize);
            let translated = content.translate(translate);
            if scale == Vec2::ONE {
                translated
            } else {
                LogicalRect::from_origin_size(translated.origin, translated.size.scaled_axes(scale))
            }
        };
        Some(visual.rect(content))
    }

    pub(crate) fn mark_order_dirty(&mut self) {
        self.paint.order_dirty = true;
        self.paint.order_epoch = self.paint.order_epoch.wrapping_add(1);
    }

    pub(crate) fn note_order_epoch(&mut self) {
        self.paint.order_epoch = self.paint.order_epoch.wrapping_add(1);
    }

    pub(crate) fn take_order_dirty(&mut self) -> bool {
        std::mem::take(&mut self.paint.order_dirty)
    }

    pub(crate) fn compute_layout(
        &mut self,
        available: taffy::Size<Option<f32>>,
    ) -> Result<LayoutReport, EngineError> {
        layout::compute_layout(self, available)
    }
    pub(crate) fn set_layout_scale(&mut self, scale: crate::math::DevicePixelRatio) -> bool {
        if self.layout_scale == scale {
            return false;
        }
        self.layout_scale = scale;
        for index in 0..self.arena.slots_len() as u32 {
            if self.arena.get_at(index).is_some() {
                self.refresh_layout_style_at(index);
            }
        }
        for cache in &mut self.layout_cache {
            cache.clear();
        }
        self.invalidate_layout(self.root);
        true
    }
    pub(crate) fn refresh_layout_style(&mut self, node: NodeId) {
        self.refresh_layout_style_at(node.index());
    }
    fn refresh_layout_style_at(&mut self, index: u32) {
        let Some(target) = self.arena.get_at(index) else {
            return;
        };
        let source = target.style().inner();
        let aligned = crate::layout::quantize::layout_style(source, self.layout_scale);
        let entry = (aligned != *source).then(|| Box::new(aligned));
        let slot = index as usize;
        if self.layout_styles.len() <= slot {
            self.layout_styles.resize_with(slot + 1, || None);
        }
        self.layout_styles[slot] = entry;
    }
    pub(crate) fn invalidate_layout(&mut self, node: NodeId) -> bool {
        layout::invalidate_layout(self, node)
    }
    pub fn invalidate_measure(&mut self, node: NodeId) -> Result<(), EngineError> {
        layout::invalidate_measure(self, node)
    }
    pub fn set_style(&mut self, node: NodeId, style: Style) -> Result<(), EngineError> {
        layout::set_style(self, node, style)
    }
    pub fn set_layout_override(
        &mut self,
        node: NodeId,
        layout_override: Option<LayoutOverride>,
    ) -> Result<(), EngineError> {
        layout::set_layout_override(self, node, layout_override)
    }
    pub(crate) fn set_virtual_row(
        &mut self,
        node: NodeId,
        top: LogicalPx,
        height: LogicalPx,
    ) -> bool {
        layout::set_virtual_row(self, node, top, height)
    }
    pub(crate) fn set_absolute_inset(&mut self, node: NodeId, origin: LogicalPoint) -> bool {
        layout::set_absolute_inset(self, node, origin)
    }
    pub(crate) fn set_absolute_size(
        &mut self,
        node: NodeId,
        size: crate::math::LogicalSize,
    ) -> bool {
        layout::set_absolute_size(self, node, size)
    }
    pub(crate) fn taffy_style(&self, slot: NodeSlot) -> &taffy::Style<SmolStr> {
        layout::taffy_style(self, slot)
    }
    pub(crate) fn taffy_children(&self, slot: NodeSlot) -> &[NodeSlot] {
        layout::taffy_children(self, slot)
    }
    pub(crate) fn taffy_cache(&mut self, slot: NodeSlot) -> &mut taffy::Cache {
        layout::taffy_cache(self, slot)
    }
    pub(crate) fn set_local_layout(&mut self, slot: NodeSlot, layout: &taffy::Layout) {
        layout::set_local_layout(self, slot, layout)
    }
    pub(crate) fn measure_of(&self, slot: NodeSlot) -> Option<&MeasureFn> {
        layout::measure_of(self, slot)
    }
    pub(crate) fn layout_override_of(&self, slot: NodeSlot) -> Option<LayoutOverride> {
        layout::layout_override_of(self, slot)
    }
    pub(crate) fn is_out_of_flow_node(&self, node: NodeId) -> bool {
        layout::is_out_of_flow_node(self, node)
    }
    pub(crate) fn begin_layout(&mut self) {
        layout::begin_layout(self)
    }
    pub(crate) fn take_report(&mut self) -> LayoutReport {
        layout::take_report(self)
    }
    pub(crate) fn stats_mut(&mut self) -> &mut LayoutStats {
        layout::stats_mut(self)
    }
    pub(crate) fn note_invalid_measure(&mut self, slot: NodeSlot, axis: Axis, value: LogicalPx) {
        layout::note_invalid_measure(self, slot, axis, value)
    }
    pub(crate) fn take_invalid_measure(&mut self) -> Option<EngineError> {
        layout::take_invalid_measure(self)
    }
    pub(crate) fn absolutize(&mut self) {
        layout::absolutize(self)
    }
    fn place_subtree(
        &mut self,
        node: NodeId,
        reference: LogicalPoint,
        epoch: u32,
        force: bool,
        parent_hidden: bool,
    ) {
        layout::place_subtree(self, node, reference, epoch, force, parent_hidden)
    }
    #[cfg(test)]
    pub(crate) fn recompute_subtree_bounds(&mut self) {
        layout::recompute_subtree_bounds(self)
    }
    pub(crate) fn subtree_bounds(&self, node: NodeId) -> LogicalRect {
        layout::subtree_bounds(self, node)
    }
    fn invalidate_caches_upwards(&mut self, node: NodeId) {
        layout::invalidate_caches_upwards(self, node)
    }
    pub(crate) fn settle_frame(&mut self) {
        layout::settle_frame(self)
    }
    fn bubble_layout(&mut self, from: NodeId) {
        layout::bubble_layout(self, from)
    }
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<HitResult> {
        layout::hit_test(self, point)
    }
    #[cfg(test)]
    pub(crate) fn set_layout_for_test(&mut self, node: NodeId, layout: LayoutBox) -> bool {
        layout::set_layout_for_test(self, node, layout)
    }
    #[cfg(test)]
    pub(crate) fn layout_cache(&self, node: NodeId) -> Option<&taffy::Cache> {
        layout::layout_cache(self, node)
    }

    pub(crate) fn mark_bind(&mut self, node: NodeId) -> bool {
        dirty::mark_bind(self, node)
    }
    pub(crate) fn mark_bind_channel(
        &mut self,
        node: NodeId,
        channel: crate::node::dependency::BindChannel,
    ) -> bool {
        dirty::mark_bind_channel(self, node, channel)
    }
    pub(crate) fn mark_interaction_channels(
        &mut self,
        node: NodeId,
        state: InteractionState,
    ) -> usize {
        dirty::mark_interaction_channels(self, node, state)
    }
    pub(crate) fn mark_paint(&mut self, node: NodeId) -> bool {
        dirty::mark_paint(self, node)
    }
    pub(crate) fn try_mark_effect_fx(&mut self, node: NodeId) -> bool {
        content::try_mark_effect_fx(self, node)
    }
    pub(crate) fn clear_effect(&mut self, node: NodeId) -> bool {
        dirty::clear_effect_fx(self, node)
    }
    #[must_use]
    pub(crate) fn has_effect_work(&self) -> bool {
        dirty::has_effect_work(self)
    }
    pub(crate) fn take_effect_work(&mut self) -> Vec<NodeId> {
        dirty::take_effect_work(self)
    }
    pub(crate) fn note_effect_repaint(&mut self) {
        self.paint.effect_repaints = self.paint.effect_repaints.saturating_add(1);
    }
    pub(crate) fn take_effect_repaints(&mut self) -> usize {
        usize::try_from(std::mem::take(&mut self.paint.effect_repaints)).unwrap_or(usize::MAX)
    }
    pub(crate) fn mark_paint_without_damage(&mut self, node: NodeId) -> bool {
        dirty::mark_paint_without_damage(self, node)
    }
    pub(crate) fn mark_paint_keep_cache(&mut self, node: NodeId) -> bool {
        dirty::mark_paint_keep_cache(self, node)
    }
    pub(crate) fn mark_translate_change(&mut self, node: NodeId) -> bool {
        dirty::mark_translate_change(self, node)
    }
    pub(crate) fn mark_layout(&mut self, node: NodeId) -> bool {
        dirty::mark_layout(self, node)
    }
    pub(crate) fn mark_a11y(&mut self, node: NodeId) -> bool {
        dirty::mark_a11y(self, node)
    }
    #[must_use]
    pub(crate) fn style_value_mask(&self, node: NodeId) -> crate::style::computed::FieldMask {
        style::style_value_mask(self, node)
    }
    pub(crate) fn style_structure_changed(&mut self) {
        style::structure_changed(self);
    }
    pub(crate) fn resolve_styles(&mut self) -> style::StyleResolveStats {
        style::resolve(self)
    }
    #[must_use]
    pub(crate) fn style_resolve_stats(&self) -> style::StyleResolveStats {
        self.style.resolve
    }
    #[must_use]
    pub(crate) fn effective_visible(&self, node: NodeId) -> bool {
        style::effective_visible(self, node)
    }
    #[must_use]
    pub(crate) fn effective_enabled(&self, node: NodeId) -> bool {
        style::effective_enabled(self, node)
    }
    #[must_use]
    pub(crate) fn effective_pointer_events(&self, node: NodeId) -> bool {
        style::effective_pointer_events(self, node)
    }
    #[must_use]
    pub(crate) fn subtree_visible_override(&self, node: NodeId) -> bool {
        style::subtree_visible_override(self, node)
    }
    #[must_use]
    pub(crate) fn subtree_pointer_events_override(&self, node: NodeId) -> bool {
        style::subtree_pointer_events_override(self, node)
    }
    #[must_use]
    pub(crate) fn effective_cursor(&self, node: NodeId) -> crate::paint::style::Cursor {
        style::effective_cursor(self, node)
    }
    pub(crate) fn effective_foreground(
        &mut self,
        node: NodeId,
    ) -> Option<crate::paint::color::Color> {
        style::effective_foreground(self, node)
    }
    pub(crate) fn effective_text_style(
        &mut self,
        node: NodeId,
        base: &crate::text::TextStylePatch,
    ) -> crate::text::TextStylePatch {
        style::effective_text_style(self, node, base)
    }
    pub(crate) fn mark_structure(&mut self, node: NodeId) -> bool {
        dirty::mark_structure(self, node)
    }
    pub(crate) fn mark_subtree_paint(&mut self, node: NodeId) -> usize {
        dirty::mark_subtree_paint(self, node)
    }
    pub(crate) fn invalidate_context(&mut self, node: NodeId, delta: LogicalPoint) -> usize {
        dirty::invalidate_context(self, node, delta)
    }
    pub(crate) fn mark_subtree_a11y(&mut self, node: NodeId) -> usize {
        dirty::mark_subtree_a11y(self, node)
    }
    pub(crate) fn mark_interaction_subscribers(&mut self, state: InteractionState) -> usize {
        dirty::mark_interaction_subscribers(self, state)
    }
    pub(crate) fn clear_bind(&mut self, node: NodeId) -> bool {
        dirty::clear_bind(self, node)
    }
    pub(crate) fn clear_paint(&mut self, node: NodeId) -> bool {
        dirty::clear_paint(self, node)
    }
    pub(crate) fn clear_a11y(&mut self, node: NodeId) -> bool {
        dirty::clear_a11y(self, node)
    }
    #[must_use]
    pub(crate) fn a11y_dirty(&self) -> usize {
        dirty::a11y_dirty(self)
    }
    fn touch(&mut self, node: NodeId, flags: DirtyFlags) -> bool {
        dirty::touch(self, node, flags)
    }
    fn touch_layout_only(&mut self, node: NodeId) -> bool {
        dirty::touch_layout_only(self, node)
    }
    #[must_use]
    pub(crate) fn has_layout_work(&self) -> bool {
        !self.dirty.layout.is_empty()
    }
    #[must_use]
    pub(crate) fn has_paint_work(&self) -> bool {
        !self.dirty.paint.is_empty()
    }

    #[must_use]
    pub fn paint_counters(&self) -> PaintCounters {
        PaintCounters {
            visited_nodes: self.paint.visited,
            order_rebuilds: self.paint.order_rebuilds,
            order_splice_roots: self.paint.order_splice_roots,
            full_frames: self.paint.full_frames,
            incremental_frames: self.paint.incremental_frames,
        }
    }

    pub(crate) fn take_force_full_paint(&mut self) -> bool {
        std::mem::take(&mut self.paint.force_full_paint)
    }

    #[must_use]
    pub(crate) fn structure_epoch(&self) -> u32 {
        self.structure_epoch
    }

    pub(crate) fn structure_changed(&self) -> bool {
        self.structure_epoch != self.paint.painted_structure_epoch
    }

    #[must_use]
    pub(crate) fn scroll_registry_changed(&self) -> bool {
        self.scroll_reg_epoch != self.paint.painted_scroll_reg_epoch
    }

    pub(crate) fn note_paint_frame(&mut self, full_path: bool, visited: usize) {
        self.paint.visited = visited;
        self.paint.painted_structure_epoch = self.structure_epoch;
        if full_path {
            self.paint.full_frames = self.paint.full_frames.saturating_add(1);
            self.paint.painted_scroll_reg_epoch = self.scroll_reg_epoch;
        } else {
            self.paint.incremental_frames = self.paint.incremental_frames.saturating_add(1);
        }
    }

    pub(crate) fn reset_paint_visited(&mut self) {
        self.paint.visited = 0;
    }

    pub(crate) fn note_order_rebuild(&mut self) {
        self.paint.order_rebuilds = self.paint.order_rebuilds.saturating_add(1);
    }

    pub(crate) fn note_order_splice_roots(&mut self, roots: usize) {
        self.paint.order_splice_roots = roots;
    }

    pub(crate) fn take_paint_work(&mut self) -> Vec<NodeId> {
        let NodeTree { dirty, .. } = self;
        let mut out = std::mem::take(&mut dirty.scratch);
        dirty.paint.snapshot_into(&mut out);
        #[cfg(feature = "test-support")]
        for node in &out {
            self.note_scanned(*node);
        }
        out
    }

    pub(crate) fn begin_order_frame(&mut self) {
        self.paint.order_tracking = true;
        self.paint.order_frame_splices = 0;
        self.paint.order_fallback = false;
    }

    pub(crate) fn begin_full_paint(&mut self) {
        self.paint.order_tracking = false;
    }

    #[must_use]
    pub(crate) fn order_tracking(&self) -> bool {
        self.paint.order_tracking
    }

    pub(crate) fn suspend_order_tracking(&mut self) {
        self.paint.order_tracking = false;
    }

    pub(crate) fn note_order_splice(&mut self) {
        self.paint.order_splices = self.paint.order_splices.saturating_add(1);
        self.paint.order_frame_splices = self.paint.order_frame_splices.saturating_add(1);
    }

    pub(crate) fn note_order_emission_splice(&mut self) {
        self.note_order_splice();
        if self.paint.order_frame_splices >= content::ORDER_SPLICE_LIMIT
            && self.paint.order_tracking
        {
            self.suspend_order_tracking();
            self.request_order_fallback();
        }
    }

    pub(crate) fn end_order_frame(&mut self) {
        self.paint.order_tracking = true;
    }

    pub(crate) fn take_order_splices(&mut self) -> usize {
        std::mem::take(&mut self.paint.order_splices)
    }

    pub(crate) fn request_order_fallback(&mut self) {
        self.paint.order_fallback = true;
    }

    pub(crate) fn take_order_fallback(&mut self) -> bool {
        std::mem::take(&mut self.paint.order_fallback)
    }

    pub(crate) fn force_full_paint(&mut self) {
        self.paint.force_full_paint = true;
    }

    pub(crate) fn begin_full_scroll_slots(&mut self) {
        self.scroll_slot_of.fill(0);
    }

    #[must_use]
    pub(crate) fn scroll_slot_cached(&self, node: NodeId) -> u32 {
        self.scroll_slot_of
            .get(node.index() as usize)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn set_scroll_slot(&mut self, node: NodeId, slot: u32) {
        let index = node.index() as usize;
        if self.scroll_slot_of.len() <= index {
            self.scroll_slot_of.resize(index + 1, 0);
        }
        self.scroll_slot_of[index] = slot;
    }

    #[must_use]
    pub(crate) fn color_patch(&self, node: NodeId) -> ColorPatchSlot {
        self.color_patch_slots
            .get(node.index() as usize)
            .copied()
            .unwrap_or(ColorPatchSlot::NONE)
    }

    #[must_use]
    pub(crate) fn color_patch_slot(&self, node: NodeId) -> u32 {
        self.color_patch(node).palette_slot
    }

    pub(crate) fn set_color_patch(&mut self, node: NodeId, slot: ColorPatchSlot) {
        let index = node.index() as usize;
        if self.color_patch_slots.len() <= index {
            self.color_patch_slots
                .resize(index + 1, ColorPatchSlot::NONE);
        }
        self.color_patch_slots[index] = slot;
    }

    #[must_use]
    pub(crate) fn has_bind_work(&self) -> bool {
        !self.dirty.bind.is_empty()
    }

    pub(crate) fn take_dirty_bind(&mut self) -> Vec<NodeId> {
        dirty::take_dirty_bind(self)
    }
    pub(crate) fn take_damage_cleanup(&mut self) -> Vec<NodeId> {
        dirty::take_damage_cleanup(self)
    }
    pub(crate) fn take_a11y(&mut self) -> Vec<NodeId> {
        dirty::take_a11y(self)
    }
    pub(crate) fn recycle(&mut self, mut buffer: Vec<NodeId>) {
        buffer.clear();
        self.dirty.scratch = buffer;
    }
    #[must_use]
    pub(crate) fn has_bound_nodes(&self) -> bool {
        self.style.bound_nodes > 0
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn paint_cache(&self, node: NodeId) -> bool {
        self.arena.get(node).is_some_and(Node::paint_cache)
    }
    #[cfg(test)]
    pub(crate) fn clear_all_dirty_for_test(&mut self) {
        dirty::clear_all_dirty_for_test(self)
    }
    #[cfg(test)]
    pub(crate) fn set_dirty_for_test(&mut self, node: NodeId, flags: DirtyFlags) -> bool {
        dirty::set_dirty_for_test(self, node, flags)
    }
    #[cfg(test)]
    pub(crate) fn set_paint_cache_for_test(&mut self, node: NodeId, reusable: bool) -> bool {
        match self.arena.get_mut(node) {
            Some(target) => {
                target.set_paint_cache(reusable);
                true
            }
            None => false,
        }
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn note_scanned(&self, node: NodeId) {
        self.scanned.borrow_mut().insert(node);
    }
    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn scanned_nodes(&self) -> usize {
        self.scanned.borrow().len()
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn reset_scanned_nodes(&self) {
        self.scanned.borrow_mut().clear();
    }

    pub(crate) fn text_content(&self, node: NodeId) -> Option<&TextContent> {
        content::text_content(self, node)
    }

    #[must_use]
    pub(crate) fn canvas(&self, node: NodeId) -> Option<&Arc<Canvas>> {
        content::canvas(self, node)
    }

    #[must_use]
    pub(crate) fn canvas_generation(&self, node: NodeId) -> Option<u32> {
        self.arena.get(node).map(Node::canvas_generation)
    }
    pub(crate) fn set_canvas(
        &mut self,
        node: NodeId,
        canvas: crate::paint::canvas::Canvas,
    ) -> bool {
        content::set_canvas(self, node, canvas)
    }

    pub(crate) fn take_images_need_refresh(&mut self) -> bool {
        std::mem::take(&mut self.images_need_refresh)
    }
    pub(crate) fn image_nodes(&self) -> &[NodeId] {
        &self.image_nodes
    }

    pub(crate) fn canvas_nodes(&self) -> &[NodeId] {
        &self.canvas_nodes
    }
    #[cfg(test)]
    pub(crate) fn text_node_memory_per_node(&self) -> f64 {
        content::text_node_memory_per_node(self)
    }

    pub(crate) fn text_nodes(&self) -> &[NodeId] {
        &self.text_nodes
    }
    pub(crate) fn refresh_image_intrinsics(
        &mut self,
        resources: &crate::resources::ResourceCache,
        dpr: crate::math::DevicePixelRatio,
    ) -> usize {
        image::refresh_intrinsics(self, resources, dpr)
    }
    pub(crate) fn prepare_image_variants(
        &mut self,
        resources: &mut crate::resources::ResourceCache,
        dpr: crate::math::DevicePixelRatio,
    ) -> image::PrepareImageVariants {
        image::prepare_variants(self, resources, dpr)
    }
    pub(crate) fn mark_bitmap_images_paint(
        &mut self,
        resources: &crate::resources::ResourceCache,
    ) -> usize {
        image::mark_bitmap_paint(self, resources)
    }
    pub(crate) fn resolve_pending_images(
        &mut self,
        resolved: &ahash::HashMap<
            crate::resources::PendingResource,
            crate::resources::ResourceImage,
        >,
        dpr: crate::math::DevicePixelRatio,
    ) -> usize {
        image::resolve_pending(self, resolved, dpr)
    }
    pub(crate) fn invalidate_images_with_resource(&mut self, resource: ResourceId) -> usize {
        image::invalidate_with_resource(self, resource)
    }
    pub(crate) fn invalidate_dead_images(
        &mut self,
        resources: &crate::resources::ResourceCache,
    ) -> usize {
        image::invalidate_dead(self, resources)
    }
    pub(crate) fn set_image_resource(&mut self, node: NodeId, resource: ResourceId) -> bool {
        image::set_resource(self, node, resource)
    }

    pub(crate) fn set_text_content(&mut self, node: NodeId, content: TextContent) -> bool {
        content::set_text_content(self, node, content)
    }
    fn mark_text_dirty(&mut self, node: NodeId) {
        content::mark_text_dirty(self, node)
    }
    pub(crate) fn mark_text_dirty_subtree(&mut self, node: NodeId) -> usize {
        content::mark_text_dirty_subtree(self, node)
    }
    pub(crate) fn take_text_dirty(&mut self, out: &mut Vec<NodeId>) {
        content::take_text_dirty(self, out)
    }
    #[cfg(test)]
    pub(crate) fn text_dirty_len(&self) -> usize {
        content::text_dirty_len(self)
    }
    pub(crate) fn mark_text_layout_dirty(&mut self, node: NodeId) {
        content::mark_text_layout_dirty(self, node)
    }
    pub(crate) fn take_text_layout_dirty(&mut self, out: &mut Vec<NodeId>) {
        content::take_text_layout_dirty(self, out)
    }
    #[cfg(test)]
    pub(crate) fn text_layout_dirty_len(&self) -> usize {
        content::text_layout_dirty_len(self)
    }
    pub(crate) fn invalidate_text_lines(&mut self) -> usize {
        content::invalidate_text_lines(self)
    }
    pub(crate) fn invalidate_text_generations(&mut self) -> usize {
        content::invalidate_text_generations(self)
    }
    pub(crate) fn mark_canvas_nodes_paint(&mut self) -> usize {
        content::mark_canvas_nodes_paint(self)
    }
    pub(crate) fn install_text_block(
        &mut self,
        node: NodeId,
        block: std::sync::Arc<crate::text::block::TextBlock>,
        shaped: Option<std::sync::Arc<crate::text::shape::ShapedText>>,
        layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        dpi_epoch: u32,
        measured: LogicalSize,
    ) -> bool {
        content::install_text_block(
            self,
            node,
            block,
            shaped,
            layout_key,
            explicit_style,
            dpi_epoch,
            measured,
        )
    }
    #[cfg(test)]
    pub(crate) fn install_text_line_for_test(
        &mut self,
        node: NodeId,
        content: &crate::text::TextContent,
        line: Rc<ShapedLine>,
        width: LogicalPx,
    ) -> bool {
        content::install_text_line_for_test(self, node, content, line, width)
    }
    #[cfg(test)]
    pub(crate) fn set_text_line(
        &mut self,
        node: NodeId,
        line: Rc<ShapedLine>,
        width: LogicalPx,
    ) -> bool {
        content::set_text_line(self, node, line, width)
    }
    pub(crate) fn text_content_width(&self, node: NodeId) -> LogicalPx {
        content::text_content_width(self, node)
    }
    #[cfg(test)]
    pub(crate) fn text_line(&self, node: NodeId) -> Option<ShapedLine> {
        content::text_line(self, node)
    }
    #[cfg(test)]
    pub(crate) fn text_measured_size(&self, node: NodeId) -> Option<LogicalSize> {
        content::text_measured_size(self, node)
    }
    pub(crate) fn text_slot(&self, node: NodeId) -> Option<&TextSlot> {
        content::text_slot(self, node)
    }
    pub(crate) fn text_slot_mut(&mut self, node: NodeId) -> Option<&mut TextSlot> {
        content::text_slot_mut(self, node)
    }
    pub(crate) fn refresh_text_style(
        &mut self,
        node: NodeId,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    ) -> bool {
        content::refresh_text_style(self, node, explicit_style)
    }
    #[must_use]
    pub(crate) fn editable(&self, node: NodeId) -> Option<&EditableText> {
        content::editable(self, node)
    }
    pub(crate) fn editable_mut(&mut self, node: NodeId) -> Option<&mut EditableText> {
        content::editable_mut(self, node)
    }
    pub(crate) fn note_text_edit_range(&mut self, node: NodeId, range: core::ops::Range<usize>) {
        content::note_text_edit_range(self, node, range);
    }

    pub(crate) fn take_text_edit_range(&mut self, node: NodeId) -> Option<core::ops::Range<usize>> {
        content::take_text_edit_range(self, node)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn text_edit_range(&self, node: NodeId) -> Option<&core::ops::Range<usize>> {
        content::text_edit_range(self, node)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn text_paragraphs(
        &self,
        node: NodeId,
    ) -> Option<&[std::sync::Arc<crate::text::block::ParagraphLayout>]> {
        content::text_paragraphs(self, node)
    }

    pub(crate) fn refresh_text_measure(
        &mut self,
        node: NodeId,
        block: &std::sync::Arc<crate::text::block::TextBlock>,
    ) -> bool {
        content::refresh_text_measure(self, node, block)
    }

    pub(crate) fn reload_text_block_in_place(
        &mut self,
        node: NodeId,
        block: std::sync::Arc<crate::text::block::TextBlock>,
        layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        dpi_epoch: u32,
        measured: LogicalSize,
        edited_paragraph: usize,
    ) -> bool {
        content::reload_text_block_in_place(
            self,
            node,
            block,
            layout_key,
            explicit_style,
            dpi_epoch,
            measured,
            edited_paragraph,
        )
    }

    #[must_use]
    pub(crate) fn text_block(
        &self,
        node: NodeId,
    ) -> Option<&std::sync::Arc<crate::text::block::TextBlock>> {
        content::text_block(self, node)
    }

    pub(crate) fn set_text_block(
        &mut self,
        node: NodeId,
        block: std::sync::Arc<crate::text::block::TextBlock>,
    ) -> bool {
        content::set_text_block(self, node, block)
    }

    #[must_use]
    pub(crate) fn text_paragraph_at_byte(&self, node: NodeId, byte: usize) -> Option<usize> {
        content::text_paragraph_at_byte(self, node, byte)
    }

    #[must_use]
    pub(crate) fn text_paragraph_bytes(
        &self,
        node: NodeId,
        index: usize,
    ) -> Option<core::ops::Range<usize>> {
        content::text_paragraph_bytes(self, node, index)
    }

    #[must_use]
    pub(crate) fn text_paragraphs_for_edit(
        &self,
        node: NodeId,
        range: core::ops::Range<usize>,
    ) -> Option<core::ops::Range<usize>> {
        content::text_paragraphs_for_edit(self, node, range)
    }

    #[must_use]
    pub(crate) fn text_layout_width(&self, node: NodeId) -> Option<LogicalPx> {
        content::expected_layout_width(self, node)
    }
    #[must_use]
    pub(crate) fn text_laid_width(&self, node: NodeId) -> Option<LogicalPx> {
        content::laid_width(self, node)
    }
    #[cfg(test)]
    pub(crate) fn editable_slot_for_test(&self, node: NodeId) -> Option<&EditableText> {
        self.editable_slots
            .get(node.index() as usize)
            .and_then(|slot| slot.as_deref())
    }
    pub fn text_selection_rects(
        &self,
        node: NodeId,
        anchor: usize,
        focus: usize,
    ) -> Result<Vec<LogicalRect>, EngineError> {
        content::text_selection_rects(self, node, anchor, focus)
    }
    pub fn text_caret_rect(
        &self,
        node: NodeId,
        byte_index: usize,
    ) -> Result<LogicalRect, EngineError> {
        content::text_caret_rect(self, node, byte_index)
    }
    pub(crate) fn text_byte_index_at(
        &self,
        node: NodeId,
        local_point: LogicalPoint,
    ) -> Result<usize, EngineError> {
        content::text_byte_index_at(self, node, local_point)
    }
    pub(crate) fn invalidate_text_line(&mut self, node: NodeId) -> bool {
        content::invalidate_text_line(self, node)
    }

    pub(crate) fn invalidate_text_layout(&mut self, node: NodeId) -> bool {
        content::invalidate_text_layout(self, node)
    }
    pub(crate) fn mark_all_text_dirty(&mut self) {
        content::mark_all_text_dirty(self)
    }
    pub(crate) fn take_bind_text(
        &mut self,
        node: NodeId,
    ) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>> {
        content::take_bind_text(self, node)
    }
    pub(crate) fn put_bind_text(
        &mut self,
        node: NodeId,
        bind_text: Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>,
    ) -> bool {
        content::put_bind_text(self, node, bind_text)
    }
    pub(crate) fn take_geometry_damage_escalation(&mut self) -> bool {
        content::take_geometry_damage_escalation(self)
    }
    #[must_use]
    pub(crate) fn geometry_transform(&self, node: NodeId) -> Transform {
        content::geometry_transform(self, node)
    }
    #[must_use]
    pub(crate) fn has_geometry_transforms(&self) -> bool {
        content::has_geometry_transforms(self)
    }
    pub(crate) fn set_geometry_transform(
        &mut self,
        node: NodeId,
        transform: Transform,
        extra_damage: LogicalRect,
    ) -> Result<(), EngineError> {
        content::set_geometry_transform(self, node, transform, extra_damage)
    }
    pub(crate) fn content_offset(&self, node: NodeId) -> LogicalPoint {
        content::content_offset(self, node)
    }
    pub(crate) fn chunk_of(&self, node: NodeId) -> Option<ChunkId> {
        content::chunk_of(self, node)
    }
    pub(crate) fn chunk_count(&self, node: NodeId) -> usize {
        content::chunk_count(self, node)
    }
    pub(crate) fn chunk_at(&self, node: NodeId, index: usize) -> Option<ChunkId> {
        content::chunk_at(self, node, index)
    }
    pub(crate) fn set_chunk_head(&mut self, node: NodeId, head: ChunkId) {
        content::set_chunk_head(self, node, head)
    }
    pub(crate) fn append_chunk(&mut self, node: NodeId, id: ChunkId) {
        content::append_chunk(self, node, id)
    }
    pub(crate) fn release_node_chunks(&mut self, node: NodeId) -> usize {
        content::release_node_chunks(self, node)
    }
    pub(crate) fn clear_render_slot(&mut self, node: NodeId) {
        content::clear_render_slot(self, node)
    }
    pub(crate) fn detach_chunk(&mut self, node: NodeId, id: ChunkId) -> bool {
        content::detach_chunk(self, node, id)
    }
    pub(crate) fn order_initialize_new_node(&mut self, node: NodeId, parent: NodeId, index: usize) {
        content::order_initialize_new_node(self, node, parent, index)
    }
    pub(crate) fn order_insert_subtree(
        &mut self,
        node: NodeId,
        parent: NodeId,
        index: usize,
        chunks: &[ChunkId],
    ) {
        content::order_insert_subtree(self, node, parent, index, chunks)
    }
    pub(crate) fn order_remove_subtree(&mut self, node: NodeId, parent: NodeId, index: usize) {
        content::order_remove_subtree(self, node, parent, index)
    }
    pub(crate) fn order_subtree_chunks(&self, node: NodeId) -> SmallVec<[ChunkId; 8]> {
        content::order_subtree_chunks(self, node)
    }
    pub(crate) fn order_rebuild_subtree(&mut self, node: NodeId) {
        content::order_rebuild_subtree(self, node)
    }
    pub(crate) fn adjust_subtree_chunks(&mut self, node: NodeId, delta: i64) {
        content::adjust_subtree_chunks(self, node, delta)
    }
    #[cfg(test)]
    pub(crate) fn order_matches_tree(&self) -> bool {
        content::order_matches_tree(self)
    }
    pub(crate) fn rebuild_render_order(&mut self) -> Vec<ChunkId> {
        content::rebuild_render_order(self)
    }
    pub fn order(&self) -> &[ChunkId] {
        self.chunks.order()
    }

    pub(crate) fn set_order(&mut self, order: &[ChunkId]) {
        self.chunks.set_order(order)
    }
    pub(crate) fn baked_geometry_chunks(
        &self,
        node: NodeId,
    ) -> Option<&SmallVec<[BakedGeometryChunk; 2]>> {
        content::baked_geometry_chunks(self, node)
    }
    pub(crate) fn resize_baked_geometry_chunks(&mut self, node: NodeId, len: usize) {
        content::resize_baked_geometry_chunks(self, node, len)
    }
    pub(crate) fn set_baked_geometry_chunk(
        &mut self,
        node: NodeId,
        chunk: usize,
        baked: BakedGeometryChunk,
    ) {
        content::set_baked_geometry_chunk(self, node, chunk, baked)
    }

    pub(crate) fn mark_geometry_updated(&mut self, geometry: GeometryId) -> usize {
        content::mark_geometry_updated(self, geometry)
    }
    pub(crate) fn bind_geometry_node(&mut self, geometry: GeometryId, node: NodeId) {
        content::bind_geometry_node(self, geometry, node)
    }
    pub(crate) fn chunk_offset(&self, node: NodeId) -> LogicalPoint {
        content::chunk_offset(self, node)
    }
    pub(crate) fn set_chunk_offset(&mut self, node: NodeId, offset: LogicalPoint) {
        content::set_chunk_offset(self, node, offset)
    }
    #[must_use]
    pub(crate) fn chunk_origin(&self, node: NodeId) -> Option<LogicalPoint> {
        content::chunk_origin(self, node)
    }
    #[must_use]
    pub(crate) fn chunk_origin_at(&self, index: usize) -> Option<LogicalPoint> {
        content::chunk_origin_at(self, index)
    }
    pub(crate) fn set_chunk_origin(&mut self, node: NodeId, origin: Option<LogicalPoint>) {
        content::set_chunk_origin(self, node, origin)
    }

    #[must_use]
    pub(crate) fn painted_extent(&self, node: NodeId) -> Option<PaintedExtent> {
        content::painted_extent(self, node)
    }
    pub(crate) fn set_painted_extent(&mut self, node: NodeId, extent: Option<PaintedExtent>) {
        content::set_painted_extent(self, node, extent)
    }
    #[must_use]
    pub(crate) fn popup_transform(&self, node: NodeId) -> Option<PopupTransform> {
        content::popup_transform(self, node)
    }
    pub(crate) fn set_popup_transform(&mut self, node: NodeId, transform: Option<PopupTransform>) {
        content::set_popup_transform(self, node, transform)
    }
    #[must_use]
    pub(crate) fn popup_pointer_transparent(&self, node: NodeId) -> bool {
        content::popup_pointer_transparent(self, node)
    }
    pub(crate) fn set_popup_pointer_transparent(&mut self, node: NodeId, transparent: bool) {
        content::set_popup_pointer_transparent(self, node, transparent)
    }
    #[must_use]
    pub(crate) fn is_popup_root(&self, node: NodeId) -> bool {
        self.popup_root == Some(node)
    }
    #[must_use]
    pub(crate) fn popup_input_blocked(&self, node: NodeId) -> bool {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if content::popup_transform(self, current).is_some_and(|transform| transform.blocked) {
                return true;
            }
            cursor = self.parent(current);
        }
        false
    }
    pub(crate) fn set_paint_scale(&mut self, node: NodeId, scale: f32, pivot: LogicalPoint) {
        content::set_paint_scale(self, node, scale, pivot)
    }
    pub(crate) fn paint_state(
        &self,
        slot: NodeSlot,
        animated_opacity: f32,
        screen_offset: LogicalPoint,
        bake_offset: LogicalPoint,
        inherited_opacity: f32,
        paint_scale: (f32, LogicalPoint),
    ) -> Option<PaintNodeState> {
        content::paint_state(
            self,
            slot,
            animated_opacity,
            screen_offset,
            bake_offset,
            inherited_opacity,
            paint_scale,
        )
    }
    pub(crate) fn set_reusable(&mut self, node: NodeId) {
        content::set_reusable(self, node)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn force_repaint_all(&mut self) {
        content::force_repaint_all(self)
    }
    pub(crate) fn drain_removed_chunks(&mut self) -> std::vec::Drain<'_, ChunkId> {
        self.removed_chunks.drain(..)
    }
    pub(crate) fn a11y_of(&self, node: NodeId) -> Option<&crate::a11y::tree::NodeA11y> {
        content::a11y_of(self, node)
    }
    pub(crate) fn take_bind_a11y(
        &mut self,
        node: NodeId,
    ) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>> {
        content::take_bind_a11y(self, node)
    }
    pub(crate) fn put_bind_a11y(
        &mut self,
        node: NodeId,
        bind: Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>,
    ) -> bool {
        content::put_bind_a11y(self, node, bind)
    }
    pub(crate) fn set_a11y_patch(&mut self, node: NodeId, patch: crate::a11y::A11yPatch) -> bool {
        content::set_a11y_patch(self, node, patch)
    }
    pub(crate) fn take_bind_style(
        &mut self,
        node: NodeId,
    ) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>> {
        content::take_bind_style(self, node)
    }
    pub(crate) fn put_bind_style(
        &mut self,
        node: NodeId,
        bind_style: Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>,
    ) -> bool {
        content::put_bind_style(self, node, bind_style)
    }
    pub(crate) fn take_bind_canvas(
        &mut self,
        node: NodeId,
    ) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>> {
        content::take_bind_canvas(self, node)
    }
    pub(crate) fn put_bind_canvas(
        &mut self,
        node: NodeId,
        bind_canvas: Box<dyn Fn(&mut ReadCtx<'_>) -> Canvas>,
    ) -> bool {
        content::put_bind_canvas(self, node, bind_canvas)
    }
    pub(crate) fn set_canvas_bind_bounds(&mut self, node: NodeId, bounds: LogicalRect) -> bool {
        match self.arena.get_mut(node) {
            Some(target) => {
                target.set_canvas_bind_bounds(bounds);
                true
            }
            None => false,
        }
    }
    pub(crate) fn mark_canvas_binds_on_bounds_change(&mut self) -> usize {
        dirty::mark_canvas_binds_on_bounds_change(self)
    }
    pub fn clear_canvas_bind(&mut self, node: NodeId) -> bool {
        content::clear_canvas_bind(self, node)
    }
    pub(crate) fn clear_canvas_bind_bounds(&mut self, node: NodeId) -> bool {
        content::clear_canvas_bind_bounds(self, node)
    }
    pub(crate) fn channel_deps(&self, node: NodeId, channel: BindChannel) -> Option<&[SignalId]> {
        self.arena
            .get(node)
            .and_then(|target| target.channel_deps(channel))
    }
    pub(crate) fn set_channel_deps(
        &mut self,
        node: NodeId,
        channel: BindChannel,
        deps: SmallVec<[SignalId; 8]>,
    ) -> bool {
        content::set_channel_deps(self, node, channel, deps)
    }
    #[cfg(test)]
    pub(crate) fn channel_deps_all(&self, node: NodeId) -> SmallVec<[SignalId; 8]> {
        let mut out = SmallVec::new();
        for channel in BindChannel::ALL {
            if let Some(deps) = self.channel_deps(node, channel) {
                for signal in deps {
                    if !out.contains(signal) {
                        out.push(*signal);
                    }
                }
            }
        }
        out
    }
    pub(crate) fn set_channel_interaction(
        &mut self,
        node: NodeId,
        channel: BindChannel,
        subscription: InteractionSubscription,
    ) -> InteractionSubscription {
        let union = match self.arena.get_mut(node) {
            Some(target) => {
                target.set_channel_interaction(channel, subscription);
                target.interaction_union()
            }
            None => InteractionSubscription::EMPTY,
        };
        subscribers::note(self, node, union);
        union
    }
    #[must_use]
    pub(crate) fn channel_interactions(&self, node: NodeId) -> [InteractionSubscription; 4] {
        self.arena.get(node).map_or(
            [InteractionSubscription::EMPTY; 4],
            Node::channel_interactions,
        )
    }
    pub(crate) fn set_style_patch(&mut self, node: NodeId, patch: StylePatch) -> bool {
        content::set_style_patch(self, node, patch)
    }
    #[must_use]
    pub(crate) fn interaction(&self, node: NodeId) -> Option<&NodeInteraction> {
        content::interaction(self, node)
    }
    pub(crate) fn ensure_interaction(&mut self, node: NodeId) -> Option<&mut NodeInteraction> {
        content::ensure_interaction(self, node)
    }
    pub(crate) fn take_action_handler(
        &mut self,
        node: NodeId,
        action: &Action,
    ) -> Option<crate::event::ActionHandler> {
        self.arena
            .get_mut(node)
            .and_then(Node::interaction_mut)
            .and_then(|interaction| interaction.take_handler(action))
    }
    pub(crate) fn restore_action_handler(
        &mut self,
        node: NodeId,
        action: Action,
        handler: crate::event::ActionHandler,
    ) {
        if let Some(interaction) = self.arena.get_mut(node).and_then(Node::interaction_mut) {
            interaction.restore_handler(action, handler);
        }
    }
    pub(crate) fn set_action_handler(
        &mut self,
        node: NodeId,
        action: Action,
        handler: crate::event::ActionHandler,
    ) -> bool {
        let Some(interaction) = self.ensure_interaction(node) else {
            return false;
        };
        interaction.set_handler(action, handler);
        true
    }
    pub(crate) fn clear_action_handler(&mut self, node: NodeId, action: &Action) -> bool {
        let Some(interaction) = self.ensure_interaction(node) else {
            return false;
        };
        interaction.clear_handler(action)
    }
    #[cfg(any(target_os = "macos", test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn handles_action(&self, node: NodeId, action: &Action) -> bool {
        self.interaction(node)
            .is_some_and(|interaction| interaction.has_handler(action))
    }
    #[must_use]
    #[cfg(test)]
    pub(crate) fn is_hittable(&self, node: NodeId) -> bool {
        content::is_hittable(self, node)
    }
    #[must_use]
    pub(crate) fn focus_ring(&self, node: NodeId) -> Option<crate::paint::style::FocusRing> {
        content::focus_ring(self, node)
    }
    #[must_use]
    pub(crate) fn scroll_slot(&self, node: NodeId) -> Option<ScrollSlot> {
        content::scroll_slot(self, node)
    }
    pub(crate) fn scroll_slot_mut(&mut self, node: NodeId) -> Option<&mut ScrollSlot> {
        content::scroll_slot_mut(self, node)
    }
    pub(crate) fn clear_scroll(&mut self, node: NodeId) {
        if let Some(target) = self.arena.get_mut(node)
            && let Some(interaction) = target.interaction_mut()
        {
            interaction.scroll = None;
        }
        if self.scroll_containers.contains(&node) {
            self.scroll_containers
                .retain(|container| *container != node);
            self.scroll_reg_epoch = self.scroll_reg_epoch.wrapping_add(1);
        }
    }
    #[must_use]
    #[cfg(any(test, feature = "test-support", feature = "automation"))]
    pub fn scroll_proxy(&self, node: NodeId) -> Option<NodeId> {
        content::scroll_proxy(self, node)
    }
    #[must_use]
    #[cfg(not(any(test, feature = "test-support", feature = "automation")))]
    pub(crate) fn scroll_proxy(&self, node: NodeId) -> Option<NodeId> {
        content::scroll_proxy(self, node)
    }
    pub(crate) fn set_scroll_proxy(&mut self, node: NodeId, proxy: Option<NodeId>) -> bool {
        content::set_scroll_proxy(self, node, proxy)
    }
    #[must_use]
    pub(crate) fn virtual_slot(&self, node: NodeId) -> Option<&VirtualSlot> {
        content::virtual_slot(self, node)
    }
    pub(crate) fn virtual_slot_mut(&mut self, node: NodeId) -> Option<&mut VirtualSlot> {
        content::virtual_slot_mut(self, node)
    }
    #[cfg(test)]
    pub(crate) fn set_style_for_test(&mut self, node: NodeId, style: Style) -> bool {
        content::set_style_for_test(self, node, style)
    }
    #[cfg(test)]
    pub(crate) fn set_style_patch_for_test(&mut self, node: NodeId, patch: StylePatch) -> bool {
        content::set_style_patch_for_test(self, node, patch)
    }
    #[cfg(test)]
    pub(crate) fn edit_style_for_test(&mut self, node: NodeId, edit: impl FnOnce(&mut Style)) {
        content::edit_style_for_test(self, node, edit)
    }
}
