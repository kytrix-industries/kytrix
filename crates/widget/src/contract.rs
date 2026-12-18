use std::{any::Any, cell::RefCell, rc::Rc};

use market_model::{instrument::InstrumentSelection, venue::VenueMask};
use smol_str::SmolStr;
use ui::{
    kit::{context::UiContext, icon::IconName},
    math::LogicalPoint,
    reactive::{ReactiveRuntime, ScopeId},
    tree::NodeId,
};

use crate::{
    descriptor::WidgetDescriptor,
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::{WidgetId, WidgetInstanceId},
    persistence::{PaneContentSpec, PaneId, VersionedWidgetConfig, WidgetConfig},
    services::{VenueHostRequest, WidgetHost},
    status::{WidgetStatusState, WidgetSurface},
    warm_cache::WarmPayload,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachPreview {
    pub label: SmolStr,
    pub leading_icon: Option<IconName>,
    pub accented: bool,
    pub show_dot: bool,
}

#[derive(Clone, Debug)]
pub struct DetachDragRequest {
    pub token: SmolStr,
    pub preview: DetachPreview,
    pub allow_split: bool,
    pub start_pos: LogicalPoint,
    pub current_pos: LogicalPoint,
}

pub type DetachDragSink = Rc<RefCell<Vec<(PaneId, DetachDragRequest)>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachMode {
    Split,
    Merge,
}

pub struct DetachProbe {
    pub widget_id: WidgetId,
    pub payload: Box<dyn Any>,
}

pub struct DetachedItem {
    pub widget_id: WidgetId,
    pub pane_config: Option<VersionedWidgetConfig>,
    pub pane_warm: Option<WarmPayload>,
    pub merge_payload: Option<Box<dyn Any>>,
    pub source_now_empty: bool,
}

#[derive(Default, Debug)]
pub struct WidgetOutbox {
    pub config_dirty: bool,
    pub publish_follow: Option<InstrumentSelection>,
}

impl WidgetOutbox {
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    pub fn merge(&mut self, other: Self) {
        self.config_dirty |= other.config_dirty;
        if other.publish_follow.is_some() {
            self.publish_follow = other.publish_follow;
        }
    }
}

pub struct WidgetContext<'a> {
    pub ui: UiContext<'a>,
    pub reactive: &'a mut ReactiveRuntime,
    pub host: &'a WidgetHost,
    pub scope: ScopeId,
    pub pane_id: PaneId,
    pub instance_id: WidgetInstanceId,
    pub surface: &'a mut WidgetSurface,
    pub outbox: &'a mut WidgetOutbox,
    pub missing_tab_policy: FollowMissingTabPolicy,
    pub detach_sink: DetachDragSink,
}

impl<'a> WidgetContext<'a> {
    pub fn set_status(&mut self, state: WidgetStatusState, has_content: bool) {
        self.surface
            .update(&mut self.ui, &self.host.language, state, has_content);
    }

    pub fn mark_config_dirty(&mut self) {
        self.outbox.config_dirty = true;
    }

    pub fn publish_follow(&mut self, selection: InstrumentSelection) {
        self.outbox.publish_follow = Some(selection);
    }

    pub fn begin_detach_drag(&self, request: DetachDragRequest) {
        self.detach_sink
            .borrow_mut()
            .push((self.pane_id.clone(), request));
    }

    pub fn default_widget_config<C: WidgetConfig>(&self, widget_id: &WidgetId) -> C {
        self.host.default_widget_config::<C>(widget_id)
    }

    pub fn save_default_widget_config<C: WidgetConfig>(
        &mut self,
        widget_id: &WidgetId,
        config: &C,
    ) {
        self.host.save_default_widget_config(widget_id, config);
        self.outbox.config_dirty = true;
    }

    pub fn text(&self, key: &str) -> SmolStr {
        self.host.language.text(key)
    }

    pub fn request_venue_action(&self, request: VenueHostRequest) {
        self.host.request_venue_action(request);
    }
}

pub struct WidgetInit<C, W> {
    pub header_slot: NodeId,
    pub body_slot: NodeId,
    pub config: C,
    pub warm: Option<W>,
}

pub trait Widget: Sized + 'static {
    type Config: WidgetConfig;
    type Warm: 'static;

    const DESCRIPTOR: WidgetDescriptor;

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self;

    fn poll_async(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn retry(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn on_surface_action(&mut self, _action_id: u16, _ctx: &mut WidgetContext<'_>) {}

    fn referenced_venues(&self) -> VenueMask {
        VenueMask::EMPTY
    }

    fn on_theme_or_locale(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn active_selection(&self) -> Option<InstrumentSelection> {
        None
    }

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        FollowOutcome::Ignored
    }

    fn peek_detach(&self, _token: &str) -> Option<DetachProbe> {
        None
    }

    fn can_accept_merge(&self, _probe: &DetachProbe, _ctx: &WidgetContext<'_>) -> bool {
        false
    }

    fn detach_item(
        &mut self,
        _token: &str,
        _mode: DetachMode,
        _ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        None
    }

    fn accept_merge(
        &mut self,
        _payload: Box<dyn Any>,
        _drop_pos: LogicalPoint,
        _ctx: &mut WidgetContext<'_>,
    ) -> bool {
        false
    }

    fn config(&self) -> Self::Config;

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        None
    }

    fn unmount(&mut self, _ctx: &mut WidgetContext<'_>) {}
}

pub(crate) trait ErasedWidget {
    fn descriptor(&self) -> WidgetDescriptor;
    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>);
    fn retry(&mut self, ctx: &mut WidgetContext<'_>);
    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>);
    fn referenced_venues(&self) -> VenueMask;
    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>);
    fn active_selection(&self) -> Option<InstrumentSelection>;
    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome;
    fn peek_detach(&self, token: &str) -> Option<DetachProbe>;
    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool;
    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem>;
    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool;
    fn snapshot_content(&self) -> PaneContentSpec;
    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<WarmPayload>;
    fn unmount(&mut self, ctx: &mut WidgetContext<'_>);
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

pub(crate) struct WidgetAdapter<W: Widget> {
    inner: W,
}

impl<W: Widget> WidgetAdapter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Widget> ErasedWidget for WidgetAdapter<W> {
    fn descriptor(&self) -> WidgetDescriptor {
        W::DESCRIPTOR
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.poll_async(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.retry(ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.inner.on_surface_action(action_id, ctx);
    }

    fn referenced_venues(&self) -> VenueMask {
        self.inner.referenced_venues()
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.on_theme_or_locale(ctx);
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.inner.active_selection()
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.inner.on_follow_instrument(selection, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.inner.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        self.inner.can_accept_merge(probe, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.inner.detach_item(token, mode, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.inner.accept_merge(payload, drop_pos, ctx)
    }

    fn snapshot_content(&self) -> PaneContentSpec {
        let cfg = self.inner.config();
        let encoded = VersionedWidgetConfig::encode(&cfg).ok();
        PaneContentSpec::Widget {
            widget_id: SmolStr::new(W::DESCRIPTOR.id.as_str()),
            config: encoded,
        }
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<WarmPayload> {
        self.inner
            .dehydrate(ctx)
            .map(|w| Box::new(w) as WarmPayload)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.unmount(ctx);
    }

    fn as_any(&self) -> &dyn Any {
        &self.inner
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        &mut self.inner
    }
}
