use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{kit::icon::IconName, math::LogicalPoint, tree::NodeId};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::{PaneHeaderSlots, mount_split_header},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::ShippingChokepointsConfig,
    map::build_map_chart,
    model::{
        self, ATTRIBUTION_URL, Camera, ChokepointError, ChokepointWarm, Projection, Vessel,
        VesselStore, WHEEL_ZOOM_STEP, sign_in_notice,
    },
    palette::MapPalette,
    scene::{self, MapScene},
    service::{ChokepointStreamEvent, ChokepointStreamService},
    ship::{SHIP_TYPE_COUNT, ShipType, ShipTypeFilter},
    ui::{
        HudRenderInput, MapStageHandles, ToolbarRenderInput, UiAction, UiActionQueue,
        clear_children_and_layout_cache, mount_map_stage, remove_node_and_clear_layout,
        render_hover_card, render_hud, render_map_labels, render_toolbar, update_map_chart,
        update_map_stage_backdrop,
    },
};

pub struct ShippingChokepointsWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    header_slots: PaneHeaderSlots,
    stage: MapStageHandles,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<ChokepointStreamService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_window_width: f32,
    viewport_size: [f32; 2],
    scene: Option<&'static MapScene>,
    store: VesselStore,
    all_vessels: Vec<Vessel>,
    visible_vessels: Vec<Vessel>,
    present_types: Vec<ShipType>,
    counts_by_type: [usize; SHIP_TYPE_COUNT],
    filter: ShipTypeFilter,
    camera: Camera,
    hovered_mmsi: Option<u32>,
    hover_card: Option<NodeId>,
    dragging: bool,
    last_pointer: Option<LogicalPoint>,
    shipping_entitled: Option<bool>,
    error: Option<ChokepointError>,
    subscribed: bool,
    status_dirty: bool,
    toolbar_dirty: bool,
    map_dirty: bool,
    labels_dirty: bool,
    hud_dirty: bool,
    hover_dirty: bool,
}

impl ShippingChokepointsWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(ChokepointStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn ensure_scene(&mut self) -> Result<&'static MapScene, ChokepointError> {
        if let Some(scene) = self.scene {
            return Ok(scene);
        }
        let parsed = scene::map_scene().map_err(ChokepointError::from)?;
        self.scene = Some(parsed);
        Ok(parsed)
    }

    fn rebuild_vessel_cache(&mut self) {
        let prev_total = self.all_vessels.len();
        let prev_counts = self.counts_by_type;
        self.all_vessels = self.store.vessels();
        self.present_types = model::present_ship_types(&self.all_vessels);
        self.counts_by_type = model::count_by_ship_type(&self.all_vessels);
        let filter = self.filter;
        self.visible_vessels = self
            .all_vessels
            .iter()
            .copied()
            .filter(|vessel| filter.matches(vessel.ship_type))
            .collect();
        if self
            .hovered_mmsi
            .is_some_and(|mmsi| !self.visible_vessels.iter().any(|v| v.mmsi == mmsi))
        {
            self.hovered_mmsi = None;
            self.hover_dirty = true;
        }
        self.map_dirty = true;
        self.hud_dirty = true;
        if self.all_vessels.len() != prev_total || self.counts_by_type != prev_counts {
            self.toolbar_dirty = true;
        }
    }

    fn clear_vessels(&mut self) {
        self.store.clear();
        self.all_vessels.clear();
        self.visible_vessels.clear();
        self.present_types.clear();
        self.counts_by_type = [0; SHIP_TYPE_COUNT];
        self.hovered_mmsi = None;
        self.map_dirty = true;
        self.hud_dirty = true;
        self.hover_dirty = true;
        self.toolbar_dirty = true;
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(sign_in_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = self.store.has_state() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.store.has_state() {
            (WidgetStatusState::Ready, true)
        } else if self.subscribed {
            (WidgetStatusState::Loading, false)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>, keep_existing: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;
        self.subscribed = false;

        if self.account_id.is_none() {
            self.shipping_entitled = None;
            self.clear_vessels();
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        if let Err(error) = self.ensure_scene() {
            self.clear_vessels();
            self.error = Some(error);
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        if !keep_existing {
            self.clear_vessels();
        }

        if !self.ensure_service(ctx) {
            self.error = Some(ChokepointError::Unavailable);
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        let has_initial_state = self.store.has_state();
        if let Some(service) = self.service.as_mut() {
            service.start_entitlements_watch();
            self.shipping_entitled = service.current_entitled();
            if self.shipping_entitled == Some(false) {
                service.stop_stream();
                self.clear_vessels();
                self.error = Some(ChokepointError::EntitlementRequired);
                self.status_dirty = true;
                self.toolbar_dirty = true;
                self.labels_dirty = true;
                self.hud_dirty = true;
                return;
            }
            service.start(has_initial_state);
        }

        self.status_dirty = true;
        self.toolbar_dirty = true;
        self.map_dirty = true;
        self.labels_dirty = true;
        self.hud_dirty = true;
    }

    fn drain_service_events(&mut self) {
        let Some(mut service) = self.service.take() else {
            return;
        };
        let entitlement_updates = service.drain_entitlements();
        for entitled in entitlement_updates {
            let prev = self.shipping_entitled.replace(entitled);
            if !entitled {
                service.stop_stream();
                self.subscribed = false;
                self.clear_vessels();
                self.error = Some(ChokepointError::EntitlementRequired);
                self.status_dirty = true;
                self.toolbar_dirty = true;
            } else if prev == Some(false) {
                self.error = None;
                self.subscribed = false;
                let has_initial_state = self.store.has_state();
                service.start(has_initial_state);
                self.status_dirty = true;
                self.toolbar_dirty = true;
            }
        }

        let events = service.drain_events();
        self.service = Some(service);
        for event in events {
            match event {
                ChokepointStreamEvent::Subscribed => {
                    self.subscribed = true;
                    self.status_dirty = true;
                }
                ChokepointStreamEvent::Update(update) => {
                    self.store.apply(&update);
                    self.rebuild_vessel_cache();
                    if self.store.has_state() && self.store.has_gap() {
                        self.error = Some(ChokepointError::SequenceGap);
                        self.status_dirty = true;
                    } else {
                        self.error = None;
                        self.status_dirty = true;
                    }
                    if self.hovered_mmsi.is_some() {
                        self.hover_dirty = true;
                    }
                }
                ChokepointStreamEvent::StaleSilence => {
                    if self.store.has_state() && self.error.is_none() {
                        self.error = Some(ChokepointError::StaleSilence);
                        self.status_dirty = true;
                    }
                }
                ChokepointStreamEvent::Failed(error) => {
                    if error.is_entitlement_required() {
                        self.clear_vessels();
                    }
                    self.error = Some(error);
                    self.status_dirty = true;
                    self.toolbar_dirty = true;
                }
            }
        }
    }

    fn map_origin_and_size(&self, ctx: &WidgetContext<'_>) -> ([f32; 2], [f32; 2]) {
        if let Some(geom) = ctx.ui.window.node_geometry(self.stage.map_root) {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 1.0 && h > 1.0 {
                return (
                    [
                        geom.world_rect.origin.x.value(),
                        geom.world_rect.origin.y.value(),
                    ],
                    [w, h],
                );
            }
        }
        ([0.0, 0.0], self.viewport_size)
    }

    fn sync_viewport_geometry(&mut self, ctx: &WidgetContext<'_>) {
        let (_, measured) = self.map_origin_and_size(ctx);
        if (measured[0] - self.viewport_size[0]).abs() > 0.5
            || (measured[1] - self.viewport_size[1]).abs() > 0.5
        {
            self.viewport_size = measured;
            self.camera = self.camera.clamped(self.viewport_size);
            self.map_dirty = true;
            self.labels_dirty = true;
            self.hud_dirty = true;
            if self.hovered_mmsi.is_some() {
                self.hover_dirty = true;
            }
        }
        let win_w = ctx.ui.window.viewport().width.value();
        if (win_w - self.last_window_width).abs() > 0.5 {
            self.last_window_width = win_w;
            self.toolbar_dirty = true;
        }
    }

    fn vessel_at_window_point(&self, pos: LogicalPoint, ctx: &WidgetContext<'_>) -> Option<u32> {
        let (origin, size) = self.map_origin_and_size(ctx);
        let local = [pos.x.value() - origin[0], pos.y.value() - origin[1]];
        if local[0] < 0.0 || local[1] < 0.0 || local[0] > size[0] || local[1] > size[1] {
            return None;
        }
        let projection = Projection::new(self.camera, size);
        if !projection.drawable() {
            return None;
        }
        let points: Vec<(u32, [f32; 2])> = self
            .visible_vessels
            .iter()
            .map(|vessel| (vessel.mmsi, projection.screen(vessel.position)))
            .collect();
        model::hit_test(&points, local)
    }

    fn handle_ui_action(&mut self, action: UiAction, ctx: &mut WidgetContext<'_>) {
        match action {
            UiAction::SelectFilter(idx) => {
                if let Some(next_filter) = ShipTypeFilter::from_option_index(idx)
                    && next_filter != self.filter
                {
                    self.filter = next_filter;
                    ctx.mark_config_dirty();
                    self.rebuild_vessel_cache();
                }
                self.toolbar_dirty = true;
            }
            UiAction::ResetView => {
                let default_cam = Camera::default().clamped(self.viewport_size);
                if self.camera != default_cam {
                    self.camera = default_cam;
                    self.hovered_mmsi = None;
                    self.map_dirty = true;
                    self.labels_dirty = true;
                    self.hover_dirty = true;
                    self.toolbar_dirty = true;
                }
            }
            UiAction::OpenAttribution => {
                ctx.host.open_url(ATTRIBUTION_URL);
            }
            UiAction::PointerDown(pos) => {
                self.dragging = true;
                self.last_pointer = Some(pos);
                ctx.ui.window.capture_pointer(self.stage.map_root);
                if self.hovered_mmsi.take().is_some() {
                    self.hover_dirty = true;
                    self.map_dirty = true;
                }
            }
            UiAction::PointerMove(pos) => {
                let prev = self.last_pointer.replace(pos);
                if self.dragging {
                    if let Some(prev) = prev {
                        let (_, size) = self.map_origin_and_size(ctx);
                        let delta = [
                            pos.x.value() - prev.x.value(),
                            pos.y.value() - prev.y.value(),
                        ];
                        let next_cam = self.camera.panned(delta, size);
                        if next_cam != self.camera {
                            self.camera = next_cam;
                            self.map_dirty = true;
                            self.labels_dirty = true;
                            self.toolbar_dirty = true;
                        }
                    }
                } else {
                    let hit = self.vessel_at_window_point(pos, ctx);
                    if hit != self.hovered_mmsi {
                        self.hovered_mmsi = hit;
                        self.map_dirty = true;
                        self.hover_dirty = true;
                    }
                }
            }
            UiAction::PointerUp(pos) => {
                let was_dragging = self.dragging;
                self.dragging = false;
                self.last_pointer = Some(pos);
                ctx.ui.window.release_pointer(self.stage.map_root);
                if was_dragging {
                    self.map_dirty = true;
                }
                let hit = self.vessel_at_window_point(pos, ctx);
                if hit != self.hovered_mmsi {
                    self.hovered_mmsi = hit;
                    self.map_dirty = true;
                    self.hover_dirty = true;
                }
            }
            UiAction::PointerLeave => {
                if !self.dragging && self.hovered_mmsi.take().is_some() {
                    self.map_dirty = true;
                    self.hover_dirty = true;
                }
            }
            UiAction::PointerCancel => {
                self.dragging = false;
                ctx.ui.window.release_pointer(self.stage.map_root);
                if self.hovered_mmsi.take().is_some() {
                    self.hover_dirty = true;
                }
                self.map_dirty = true;
            }
            UiAction::WheelZoom { position, delta_y } => {
                if !delta_y.is_finite() || delta_y == 0.0 {
                    return;
                }
                let (origin, size) = self.map_origin_and_size(ctx);
                let local = [
                    position.x.value() - origin[0],
                    position.y.value() - origin[1],
                ];
                let factor = if delta_y < 0.0 {
                    WHEEL_ZOOM_STEP
                } else {
                    1.0 / WHEEL_ZOOM_STEP
                };
                let next_cam = self.camera.zoomed_at(local, factor, size);
                if next_cam != self.camera {
                    self.camera = next_cam;
                    self.hovered_mmsi = self.vessel_at_window_point(position, ctx);
                    self.map_dirty = true;
                    self.labels_dirty = true;
                    self.hover_dirty = true;
                    self.toolbar_dirty = true;
                }
            }
        }
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        let palette = MapPalette::resolve(&ctx.ui.theme);

        if self.status_dirty {
            let (status, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }

        if self.toolbar_dirty {
            let filter_disabled = self.account_id.is_none()
                || self
                    .error
                    .as_ref()
                    .is_some_and(ChokepointError::is_entitlement_required);
            let reset_disabled =
                !self.store.has_state() || self.camera.is_default_for(self.viewport_size);
            render_toolbar(
                &mut ctx.ui,
                self.header_slots,
                &ToolbarRenderInput {
                    filter: self.filter,
                    counts: &self.counts_by_type,
                    total_count: self.all_vessels.len(),
                    filter_disabled,
                    reset_disabled,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.toolbar_dirty = false;
        }

        let projection = Projection::new(self.camera, self.viewport_size);

        if self.map_dirty {
            update_map_stage_backdrop(
                &mut ctx.ui,
                self.stage,
                &palette,
                self.visible_vessels.len(),
                self.camera.zoom,
                self.dragging,
                &ctx.host.language,
            );
            let chart = build_map_chart(
                self.scene,
                projection,
                &self.visible_vessels,
                self.hovered_mmsi,
                &palette,
                &ctx.ui.theme,
            );
            update_map_chart(&mut ctx.ui, self.stage, chart);
            self.map_dirty = false;
        }

        if self.labels_dirty {
            render_map_labels(
                &mut ctx.ui,
                self.stage,
                projection,
                &palette,
                &ctx.host.language,
            );
            self.labels_dirty = false;
        }

        if self.hud_dirty {
            render_hud(
                &mut ctx.ui,
                self.stage,
                &HudRenderInput {
                    visible_count: self.visible_vessels.len(),
                    present_types: &self.present_types,
                    filter: self.filter,
                    viewport: self.viewport_size,
                    palette: &palette,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.hud_dirty = false;
        }

        if self.hover_dirty {
            let tz = ctx.host.current_time_zone(ctx.reactive);
            let hover_data = self.hovered_mmsi.and_then(|mmsi| {
                let vessel = self.visible_vessels.iter().find(|v| v.mmsi == mmsi)?;
                let details = self.store.display(mmsi, tz)?;
                let anchor = projection.screen(vessel.position);
                Some((details, anchor))
            });
            render_hover_card(
                &mut ctx.ui,
                self.stage,
                &mut self.hover_card,
                hover_data
                    .as_ref()
                    .map(|(details, anchor)| (details, *anchor)),
                self.viewport_size,
                &ctx.host.language,
            );
            self.hover_dirty = false;
        }
    }
}

impl Widget for ShippingChokepointsWidget {
    type Config = ShippingChokepointsConfig;
    type Warm = ChokepointWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.shipping_chokepoints"),
        "widget.names.shipping_chokepoints",
        WidgetCategory::Intelligence,
        IconName::Globe,
        ShippingChokepointsConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.shipping_chokepoints")
    .with_min_size(320.0, 240.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let actions: UiActionQueue = Rc::new(RefCell::new(Vec::new()));
        let stage = mount_map_stage(
            &mut ctx.ui,
            init.body_slot,
            &actions,
            &ctx.host.dispatcher,
            &ctx.host.language,
        );

        let fallback_viewport = [
            ctx.ui.window.viewport().width.value().max(320.0),
            (ctx.ui.window.viewport().height.value() - 40.0).max(200.0),
        ];

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));

        let (store, camera, filter, viewport_size) = if let Some(warm) = matching_warm {
            let vp = if warm.viewport_size[0] > 1.0 && warm.viewport_size[1] > 1.0 {
                warm.viewport_size
            } else {
                fallback_viewport
            };
            (warm.store, warm.camera.clamped(vp), warm.filter, vp)
        } else {
            (
                VesselStore::new(),
                Camera::default().clamped(fallback_viewport),
                init.config.validated_filter(),
                fallback_viewport,
            )
        };

        let header_slots = mount_split_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            header_slots,
            stage,
            source: None,
            service: None,
            actions,
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_window_width: ctx.ui.window.viewport().width.value(),
            viewport_size,
            scene: None,
            store,
            all_vessels: Vec::new(),
            visible_vessels: Vec::new(),
            present_types: Vec::new(),
            counts_by_type: [0; SHIP_TYPE_COUNT],
            filter,
            camera,
            hovered_mmsi: None,
            hover_card: None,
            dragging: false,
            last_pointer: None,
            shipping_entitled: None,
            error: None,
            subscribed: false,
            status_dirty: true,
            toolbar_dirty: true,
            map_dirty: true,
            labels_dirty: true,
            hud_dirty: true,
            hover_dirty: false,
        };

        let restored = widget.store.has_state();
        if restored {
            widget.rebuild_vessel_cache();
        }
        widget.start_for_current_account(ctx, restored);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.start_for_current_account(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx, self.store.has_state());
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.status_dirty = true;
            self.toolbar_dirty = true;
            self.labels_dirty = true;
            self.hud_dirty = true;
            if self.hovered_mmsi.is_some() {
                self.hover_dirty = true;
            }
        }

        self.sync_viewport_geometry(ctx);
        self.drain_service_events();

        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            self.handle_ui_action(action, ctx);
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if matches!(self.error, Some(ChokepointError::EntitlementRequired)) {
            if let Some(source) = self
                .source
                .clone()
                .or_else(|| ctx.host.service::<dyn KytrixDataSource>())
            {
                ctx.host.open_url(source.account_portal_url());
            }
            return;
        }
        let keep_existing = self.store.has_state();
        self.start_for_current_account(ctx, keep_existing);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.status_dirty = true;
        self.toolbar_dirty = true;
        self.map_dirty = true;
        self.labels_dirty = true;
        self.hud_dirty = true;
        if self.hovered_mmsi.is_some() {
            self.hover_dirty = true;
        }
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        ShippingChokepointsConfig::from_filter(self.filter)
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if !self.store.has_state() {
            return None;
        }
        Some(ChokepointWarm {
            account_id,
            store: self.store.clone(),
            camera: self.camera,
            filter: self.filter,
            viewport_size: self.viewport_size,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(card) = self.hover_card.take() {
            remove_node_and_clear_layout(&mut ctx.ui, card);
        }
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
