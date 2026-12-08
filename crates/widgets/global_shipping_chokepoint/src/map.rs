use ahash::AHashMap;
use bytes::Bytes;
use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Transform, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        tree::{HitFocusSkip, NodeTree},
    },
    paint::{
        canvas::Canvas,
        color::Color,
        geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
        primitive::{Border, GeometryDraw, Quad, QuadPaint},
        style::Style,
        style_builder::StyleBuilder,
    },
    text::{TextContent, TextSlant, TextStylePatch},
};
use ui_kit::kit::size::UnifiedSize;
use widget::cx::WidgetCx;

use crate::{
    colors::MapColors,
    model::{
        self, Camera, LabelKind, LabelSize, MAX_ZOOM, MIN_ZOOM, PlacedLabel, Projection, Vessel,
        VesselDetails,
    },
    paint::{self, MapLayer, Mesh},
    scene::Scene,
    ship::{SHIP_TYPES, ShipType, ShipTypeFilter},
};

pub(super) const MAP_SELECTOR: &str = "TEST_CHOKEPOINT_MAP";

const WHEEL_ZOOM_STEP: f32 = 1.15;

const COUNTRY_LABEL_TEXT_SIZE: LogicalPx = px(21.0);

const CITY_LABEL_TEXT_SIZE: LogicalPx = px(13.0);

fn water_label_text_size() -> LogicalPx {
    UnifiedSize::Small.text_size()
}

const LABEL_HALO_OFFSETS: [[LogicalPx; 2]; 8] = [
    [px(-1.0), px(-1.0)],
    [px(0.0), px(-1.0)],
    [px(1.0), px(-1.0)],
    [px(-1.0), px(0.0)],
    [px(1.0), px(0.0)],
    [px(-1.0), px(1.0)],
    [px(0.0), px(1.0)],
    [px(1.0), px(1.0)],
];

const CARD_WIDTH: LogicalPx = px(228.0);

const CARD_MARGIN: LogicalPx = px(12.0);

const ATTRIBUTION_INSET: LogicalPx = px(8.0);

const CARD_LINE_RHYTHM: f32 = 1.618;

const CORNER_GAP: LogicalPx = px(4.0);

const ATTRIBUTION_KEY: &str = "widget.global_shipping_chokepoint.attribution";

pub(super) const ATTRIBUTION_URL: &str = "https://www.openstreetmap.org/copyright";

const HOVER_KEYS: [&str; 16] = [
    "widget.global_shipping_chokepoint.hover.ship_name",
    "widget.global_shipping_chokepoint.hover.mmsi",
    "widget.global_shipping_chokepoint.hover.imo",
    "widget.global_shipping_chokepoint.hover.call_sign",
    "widget.global_shipping_chokepoint.hover.ship_type",
    "widget.global_shipping_chokepoint.hover.flag",
    "widget.global_shipping_chokepoint.hover.destination",
    "widget.global_shipping_chokepoint.hover.eta",
    "widget.global_shipping_chokepoint.hover.draught",
    "widget.global_shipping_chokepoint.hover.dimensions",
    "widget.global_shipping_chokepoint.hover.speed",
    "widget.global_shipping_chokepoint.hover.course",
    "widget.global_shipping_chokepoint.hover.heading",
    "widget.global_shipping_chokepoint.hover.nav_status",
    "widget.global_shipping_chokepoint.hover.updated",
    "widget.global_shipping_chokepoint.hover.static_updated_at",
];

const HOVER_STACKED_KEYS: [&str; 2] = [
    "widget.global_shipping_chokepoint.hover.updated",
    "widget.global_shipping_chokepoint.hover.static_updated_at",
];

const NAV_STATUS_KEYS: [&str; 15] = [
    "widget.global_shipping_chokepoint.nav_status.0",
    "widget.global_shipping_chokepoint.nav_status.1",
    "widget.global_shipping_chokepoint.nav_status.2",
    "widget.global_shipping_chokepoint.nav_status.3",
    "widget.global_shipping_chokepoint.nav_status.4",
    "widget.global_shipping_chokepoint.nav_status.5",
    "widget.global_shipping_chokepoint.nav_status.6",
    "widget.global_shipping_chokepoint.nav_status.7",
    "widget.global_shipping_chokepoint.nav_status.8",
    "widget.global_shipping_chokepoint.nav_status.9",
    "widget.global_shipping_chokepoint.nav_status.10",
    "widget.global_shipping_chokepoint.nav_status.11",
    "widget.global_shipping_chokepoint.nav_status.12",
    "widget.global_shipping_chokepoint.nav_status.13",
    "widget.global_shipping_chokepoint.nav_status.14",
];

const TEXT_CACHE_CAPACITY: usize = 256;

const HOVER_VALUE_ROWS: usize = HOVER_KEYS.len() - HOVER_STACKED_KEYS.len();

pub(super) struct MapPicture<'a> {
    pub vessels: &'a [Vessel],
    pub present_types: &'a [ShipType],
    pub filter: ShipTypeFilter,
    pub revision: u64,
    pub zone: i32,
    pub hover: Option<VesselDetails>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PaintedKey {
    size: LogicalSize,
    camera: Camera,
    revision: u64,
    hovered: Option<u32>,
    filter: ShipTypeFilter,
    colors: MapColors,
    language: LanguageCode,
    zone: i32,
    present_types: usize,
}

struct CachedText {
    text: SmolStr,
    style: TextStylePatch,
    width: LogicalPx,
}

struct MapTextCache {
    entries: Vec<CachedText>,
}

impl MapTextCache {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(TEXT_CACHE_CAPACITY),
        }
    }

    fn content(&mut self, app: &mut App, text: &str, style: &TextStylePatch) -> TextContent {
        let entry = self.cached(app, text, style);
        TextContent::new(entry.text.clone(), entry.style.clone())
    }

    fn width(&mut self, app: &mut App, text: &str, style: &TextStylePatch) -> LogicalPx {
        self.cached(app, text, style).width
    }

    fn height(&mut self, app: &mut App, style: &TextStylePatch) -> LogicalPx {
        let content = self.content(app, "X", style);
        app.measure_text(&content, None).height
    }

    fn cached(&mut self, app: &mut App, text: &str, style: &TextStylePatch) -> &CachedText {
        let index = match self
            .entries
            .iter()
            .position(|entry| entry.text == text && entry.style == *style)
        {
            Some(index) => {
                let entry = self.entries.remove(index);
                self.entries.push(entry);
                self.entries.len() - 1
            }
            None => {
                let content = TextContent::new(text, style.clone());
                let width = app.measure_text(&content, None).width;
                if self.entries.len() == TEXT_CACHE_CAPACITY {
                    self.entries.remove(0);
                }
                self.entries.push(CachedText {
                    text: SmolStr::new(text),
                    style: style.clone(),
                    width,
                });
                self.entries.len() - 1
            }
        };
        &self.entries[index]
    }
}

struct TierGeometry {
    id: GeometryId,
    mesh: paint::LandMesh,
}

#[derive(Clone, Copy, Debug)]
struct HoverValueSlot {
    container: NodeId,
    canvas: NodeId,
}

pub(super) struct MapCanvas {
    node: Option<NodeId>,
    clip: Option<NodeId>,
    hover_values: Vec<HoverValueSlot>,
    hover_value_rects: Vec<LogicalRect>,
    bounds: Option<LogicalRect>,
    screen_origin: LogicalPoint,
    camera: Camera,
    tiers: [Option<TierGeometry>; model::LAND_TIERS],
    dynamic: Vec<GeometryId>,
    painted: Option<PaintedKey>,
    text: MapTextCache,
    hovered: Option<u32>,
    attribution: Option<LogicalRect>,
    pointer: Option<LogicalPoint>,
    dragging: bool,
}

impl MapCanvas {
    pub(super) fn new() -> Self {
        Self {
            node: None,
            clip: None,
            hover_values: Vec::with_capacity(HOVER_VALUE_ROWS),
            hover_value_rects: vec![LogicalRect::default(); HOVER_VALUE_ROWS],
            bounds: None,
            screen_origin: LogicalPoint::ZERO,
            camera: Camera::default(),
            tiers: std::array::from_fn(|_| None),
            dynamic: Vec::new(),
            painted: None,
            text: MapTextCache::new(),
            hovered: None,
            attribution: None,
            pointer: None,
            dragging: false,
        }
    }

    #[cfg(test)]
    pub(super) fn node(&self) -> Option<NodeId> {
        self.node
    }

    #[cfg(test)]
    pub(super) fn bounds(&self) -> Option<LogicalRect> {
        self.bounds
    }

    #[cfg(test)]
    pub(super) fn camera(&self) -> Camera {
        self.camera
    }

    pub(super) fn hovered(&self) -> Option<u32> {
        self.hovered
    }

    pub(super) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
    ) -> Result<(), EngineError> {
        let language = cx.language();
        let translate = cx.translate().clone();
        let theme = cx.theme().clone();
        let label = t_smol!(translate, "widget.names.global_shipping_chokepoint");
        let clip = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .flex_1()
                    .min_width_0()
                    .min_height_0()
                    .overflow_hidden()
                    .build(),
            )
            .build(cx.tree_mut(), parent)?;
        let node = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
            .id(MAP_SELECTOR)
            .style(StyleBuilder::new().size_full().build())
            .a11y(A11yOverride {
                role: Some(A11yRole::Group),
                label: Some(label),
                ..A11yOverride::default()
            })
            .bind_a11y(move |read| {
                let _language = read.read(&language);
                A11yPatch {
                    label: Some(t_smol!(
                        translate,
                        "widget.names.global_shipping_chokepoint"
                    )),
                    ..A11yPatch::default()
                }
            })
            .bind_style(move |read| {
                let _appearance = theme.appearance(read);
                ui_core::paint::style::StylePatch::default()
            })
            .build(cx.tree_mut(), clip)?;
        self.hover_values.clear();
        self.hover_value_rects.fill(LogicalRect::default());
        for _ in 0..HOVER_VALUE_ROWS {
            let container = NodeBuilder::boxed()
                .style(hover_value_style(LogicalRect::default()))
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(A11yOverride {
                    hidden: true,
                    ..A11yOverride::default()
                })
                .build(cx.tree_mut(), clip)?;
            let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
                .style(StyleBuilder::new().size_full().build())
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(A11yOverride {
                    hidden: true,
                    ..A11yOverride::default()
                })
                .build(cx.tree_mut(), container)?;
            self.hover_values.push(HoverValueSlot { container, canvas });
        }
        self.node = Some(node);
        self.clip = Some(clip);
        Ok(())
    }

    pub(super) fn sync(
        &mut self,
        cx: &mut WidgetCx<'_>,
        picture: &MapPicture<'_>,
        scene: Option<&'static Scene>,
        translate: &Translate,
    ) -> Result<bool, EngineError> {
        let Some(node) = self.node else {
            return Ok(false);
        };
        let Ok(target) = cx.tree().get(node) else {
            return Ok(false);
        };
        let bounds = target.layout().bounds;
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            return Ok(false);
        }
        self.bounds = Some(bounds);
        self.screen_origin = bounds.origin;
        self.camera = self
            .camera
            .clamped([bounds.size.width.value(), bounds.size.height.value()]);

        if self
            .hovered
            .is_some_and(|mmsi| !picture.vessels.iter().any(|vessel| vessel.mmsi == mmsi))
        {
            self.hovered = None;
        }

        let appearance = cx.theme().current(cx.app());
        let colors = MapColors::resolve(cx.theme().theme_for(appearance));
        let language = *cx.read(&cx.language());
        let key = PaintedKey {
            size: bounds.size,
            camera: self.camera,
            revision: picture.revision,
            hovered: self.hovered,
            filter: picture.filter,
            colors,
            language,
            zone: picture.zone,
            present_types: picture.present_types.len(),
        };
        if self.painted == Some(key) {
            return Ok(false);
        }

        let (canvas, dynamic, hover_values) =
            self.paint(cx.app_mut(), picture, scene, translate, &key);
        let mut changed = cx.set_canvas(node, canvas)?;
        for (index, (rect, canvas)) in hover_values.into_iter().enumerate() {
            let Some(slot) = self.hover_values.get(index).copied() else {
                continue;
            };
            if self.hover_value_rects.get(index).copied() != Some(rect) {
                cx.tree_mut()
                    .set_style(slot.container, hover_value_style(rect))?;
                if let Some(stored) = self.hover_value_rects.get_mut(index) {
                    *stored = rect;
                }
                changed = true;
            }
            changed |= cx.set_canvas(slot.canvas, canvas)?;
        }
        if changed {
            for id in std::mem::take(&mut self.dynamic) {
                cx.app_mut().geometry_mut().release(id);
            }
            self.dynamic = dynamic;
            self.painted = Some(key);
        } else {
            for id in dynamic {
                cx.app_mut().geometry_mut().release(id);
            }
        }
        Ok(changed)
    }

    fn paint(
        &mut self,
        app: &mut App,
        picture: &MapPicture<'_>,
        scene: Option<&'static Scene>,
        translate: &Translate,
        key: &PaintedKey,
    ) -> (Canvas, Vec<GeometryId>, Vec<(LogicalRect, Canvas)>) {
        let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, key.size);
        let viewport = [bounds.size.width.value(), bounds.size.height.value()];
        let projection = Projection::new(self.camera, viewport);
        let origin = [bounds.origin.x.value(), bounds.origin.y.value()];
        let colors = key.colors;
        let mut dynamic = Vec::with_capacity(4 + SHIP_TYPES.len() + 1);
        let mut segments = hover_value_canvases();
        let mut canvas = Canvas::new(bounds);

        canvas.push_quad(Quad {
            bounds,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: colors.ocean,
                border: None,
            },
        });

        if projection.drawable()
            && let Some(scene) = scene
        {
            let tier = model::land_tier(projection.metres_per_pixel());
            self.ensure_tier(app, scene, tier);
            if let Some(land) = self.tiers[tier].as_ref() {
                let visible = projection.visible_mercator();
                let cell_span = model::visible_cells(visible).grown();
                for range in paint::visible_land_ranges(
                    &land.mesh,
                    scene.land(tier_metres_per_pixel(tier)),
                    cell_span,
                    visible,
                ) {
                    canvas.push_geometry(GeometryDraw {
                        id: land.id,
                        transform: land_transform(projection),
                        color: colors.land,
                        range,
                    });
                }
            }

            for (layer, color) in paint::in_paint_order(
                paint::frame_meshes(Some(scene), projection, origin, picture.vessels),
                colors,
            ) {
                if let Some(id) = register_layer(app, layer) {
                    canvas.push_geometry(GeometryDraw::full(id, Transform::IDENTITY, color));
                    dynamic.push(id);
                }
            }

            if let Some(mmsi) = self.hovered
                && let Some(vessel) = picture.vessels.iter().find(|vessel| vessel.mmsi == mmsi)
                && let Some(id) = paint::ring_geometry(projection.screen(vessel.position), origin)
                    .and_then(|desc| register_geometry(app, desc))
            {
                canvas.push_geometry(GeometryDraw::full(id, Transform::IDENTITY, colors.hover));
                dynamic.push(id);
            }

            if projection.drawable() {
                self.paint_labels(app, &mut canvas, projection, colors, translate);
            }
            self.paint_corner(app, &mut canvas, bounds, picture, colors, translate);
            if projection.drawable() {
                self.paint_hover_card(
                    app,
                    &mut canvas,
                    &mut segments,
                    projection,
                    bounds,
                    picture,
                    colors,
                    translate,
                );
            }
        }

        (canvas, dynamic, segments)
    }

    fn ensure_tier(&mut self, app: &mut App, scene: &'static Scene, tier: usize) {
        if self.tiers[tier].is_some() {
            return;
        }
        let layer = scene.land(tier_metres_per_pixel(tier));
        let mesh = paint::land_mesh(layer);
        let id = register_mesh(app, &mesh.mesh);
        if let Some(id) = id {
            self.tiers[tier] = Some(TierGeometry { id, mesh });
        }
    }

    pub(super) fn release(&mut self, cx: &mut WidgetCx<'_>) {
        for id in std::mem::take(&mut self.dynamic) {
            cx.app_mut().geometry_mut().release(id);
        }
        for tier in &mut self.tiers {
            if let Some(tier) = tier.take() {
                cx.app_mut().geometry_mut().release(tier.id);
            }
        }
        if let Some(root) = self.clip.take().or_else(|| self.node.take())
            && cx.tree().get(root).is_ok()
        {
            let window = cx.window();
            let _ = cx.app_mut().remove_node(window, root);
        }
        self.node = None;
        self.hover_values.clear();
        self.painted = None;
        self.bounds = None;
        self.hovered = None;
        self.attribution = None;
        self.pointer = None;
        self.dragging = false;
    }

    fn paint_labels(
        &mut self,
        app: &mut App,
        canvas: &mut Canvas,
        projection: Projection,
        colors: MapColors,
        translate: &Translate,
    ) {
        let labels = placed_labels(app, &mut self.text, projection, translate, colors);
        for label in labels {
            let text = label_text(translate, label.key, label.kind);
            let style = label_style(label.kind, colors);
            let width = self.text.width(app, &text, &style);
            let origin = LogicalPoint::new(
                px(label.at[0]) - width / 2.0,
                px(label.at[1]) - style.size.expect("map labels declare a font size") / 2.0,
            );
            if matches!(label.kind, LabelKind::Country | LabelKind::City) {
                let halo = halo_style(label.kind, colors);
                for [dx, dy] in LABEL_HALO_OFFSETS {
                    push_line(
                        app,
                        &mut self.text,
                        canvas,
                        &text,
                        LogicalPoint::new(origin.x + dx, origin.y + dy),
                        &halo,
                    );
                }
            }
            push_line(app, &mut self.text, canvas, &text, origin, &style);
        }
    }

    fn paint_corner(
        &mut self,
        app: &mut App,
        canvas: &mut Canvas,
        bounds: LogicalRect,
        picture: &MapPicture<'_>,
        colors: MapColors,
        translate: &Translate,
    ) {
        let size = UnifiedSize::Small;
        let pad = size.px();
        let gap = size.gap();
        let dot = px(8.0);
        let dot_gap = px(6.0);
        let column_gap = px(12.0);
        let ink = small_style(colors.text);
        let muted = small_style(colors.muted);
        let line = self.text.height(app, &ink);

        let title = t_smol!(translate, "widget.global_shipping_chokepoint.legend.title");
        let entries = picture
            .present_types
            .iter()
            .map(|ship_type| {
                let name = t_smol!(translate, ship_type.label_key());
                let (dot_ink, name_ink) = if picture.filter.matches(*ship_type) {
                    (colors.ships[ship_type.index()], colors.text)
                } else {
                    (colors.disabled, colors.disabled)
                };
                (name, dot_ink, name_ink)
            })
            .collect::<Vec<_>>();
        let columns = 2usize;
        let mut column_width = LogicalPx::ZERO;
        for (name, _, _) in &entries {
            column_width = column_width.max(dot + dot_gap + self.text.width(app, name, &ink));
        }
        let rows = entries.len().div_ceil(columns);
        let title_width = self.text.width(app, &title, &muted);
        let grid_width = column_width * columns as f32 + column_gap * (columns as f32 - 1.0);
        let card_width = pad * 2.0 + title_width.max(grid_width);
        let card_height = pad * 2.0 + line + gap + (line + gap) * rows as f32;
        let legend = LogicalRect::new(
            bounds.origin.x + bounds.size.width - ATTRIBUTION_INSET - card_width,
            bounds.origin.y + bounds.size.height - px(32.0) - card_height,
            card_width,
            card_height,
        );
        push_panel(canvas, legend, colors);
        push_line(
            app,
            &mut self.text,
            canvas,
            &title,
            LogicalPoint::new(legend.origin.x + pad, legend.origin.y + pad),
            &muted,
        );
        for (index, (name, dot_ink, name_ink)) in entries.iter().enumerate() {
            let column = index % columns;
            let row = index / columns;
            let x = legend.origin.x + pad + (column_width + column_gap) * column as f32;
            let y = legend.origin.y + pad + line + gap + (line + gap) * row as f32;
            canvas.push_quad(Quad {
                bounds: LogicalRect::new(x, y + (line - dot) / 2.0, dot, dot),
                corner_radius: [px(2.0); 4],
                paint: QuadPaint::Solid {
                    fill: *dot_ink,
                    border: None,
                },
            });
            let style = small_style(*name_ink);
            push_line(
                app,
                &mut self.text,
                canvas,
                name,
                LogicalPoint::new(x + dot + dot_gap, y),
                &style,
            );
        }

        let count_height = pad * 2.0 + line;
        let count = LogicalRect::new(
            legend.origin.x,
            legend.origin.y - CORNER_GAP - count_height,
            card_width,
            count_height,
        );
        push_panel(canvas, count, colors);
        let label = t_smol!(
            translate,
            "widget.global_shipping_chokepoint.vessel_count_label"
        );
        push_line(
            app,
            &mut self.text,
            canvas,
            &label,
            LogicalPoint::new(count.origin.x + pad, count.origin.y + pad),
            &muted,
        );
        let number = format_smolstr!("{}", picture.vessels.len());
        let number_width = self.text.width(app, &number, &ink);
        push_line(
            app,
            &mut self.text,
            canvas,
            &number,
            LogicalPoint::new(
                count.origin.x + count.size.width - pad - number_width,
                count.origin.y + pad,
            ),
            &ink,
        );

        let credit = t_smol!(translate, ATTRIBUTION_KEY);
        let credit_width = self.text.width(app, &credit, &ink);
        let credit_height = self.text.height(app, &ink);
        let credit_rect = LogicalRect::new(
            bounds.origin.x + ATTRIBUTION_INSET,
            bounds.origin.y + bounds.size.height - px(6.0) - credit_height,
            credit_width,
            credit_height,
        );
        push_line(
            app,
            &mut self.text,
            canvas,
            &credit,
            credit_origin(credit_rect),
            &ink,
        );
        self.attribution = Some(credit_rect);
    }

    fn paint_hover_card(
        &mut self,
        app: &mut App,
        canvas: &mut Canvas,
        segments: &mut [(LogicalRect, Canvas)],
        projection: Projection,
        bounds: LogicalRect,
        picture: &MapPicture<'_>,
        colors: MapColors,
        translate: &Translate,
    ) {
        let Some(details) = picture.hover.as_ref() else {
            return;
        };
        let Some(mmsi) = self.hovered else {
            return;
        };
        let Some(vessel) = picture.vessels.iter().find(|vessel| vessel.mmsi == mmsi) else {
            return;
        };
        let size = UnifiedSize::Small;
        let pad = size.px();
        let gap = size.gap();
        let ink = small_style(colors.text);
        let muted = small_style(colors.muted);
        let line = self.text.height(app, &ink);
        let hull = projection.screen(vessel.position);
        let height = pad * 2.0 + line * 18.0 + gap * 15.0;
        let left = if px(hull[0]) + CARD_MARGIN + CARD_WIDTH <= bounds.size.width {
            px(hull[0]) + CARD_MARGIN
        } else {
            (px(hull[0]) - CARD_MARGIN - CARD_WIDTH).max(LogicalPx::ZERO)
        };
        let top = (px(hull[1]) - height / 2.0).clamp(
            LogicalPx::ZERO,
            (bounds.size.height - height - CARD_MARGIN).max(LogicalPx::ZERO),
        );
        let card = LogicalRect::new(
            bounds.origin.x + left,
            bounds.origin.y + top,
            CARD_WIDTH,
            height,
        );
        push_panel(canvas, card, colors);
        let values = hover_values(details, translate);
        let value_left = card.origin.x + pad;
        let value_right = card.origin.x + card.size.width - pad;
        let mut value_index = 0usize;
        let mut y = card.origin.y + pad;
        for (key, value) in HOVER_KEYS.iter().zip(values.iter()) {
            let label = t_smol!(translate, *key);
            push_line(
                app,
                &mut self.text,
                canvas,
                &label,
                LogicalPoint::new(card.origin.x + pad, y),
                &muted,
            );
            let value_style = small_style(colors.text);
            if HOVER_STACKED_KEYS.contains(key) {
                push_line(
                    app,
                    &mut self.text,
                    canvas,
                    value,
                    LogicalPoint::new(card.origin.x + pad, y + line),
                    &value_style,
                );
                y += line * 2.0 + gap;
            } else {
                let width = self.text.width(app, value, &value_style);
                let x = (value_right - width)
                    .max(value_left + width_of(&label, &muted, app, &mut self.text) + gap);
                let clip = LogicalRect::new(x, y, (value_right - x).max(LogicalPx::ZERO), line);
                if let Some((rect, segment)) = segments.get_mut(value_index) {
                    *rect = clip;
                    *segment =
                        Canvas::new(LogicalRect::from_origin_size(LogicalPoint::ZERO, clip.size));
                    let content = self.text.content(app, value, &value_style);
                    let _ = segment.push_text(content, LogicalPoint::ZERO);
                }
                value_index += 1;
                y += line + gap;
            }
        }
    }

    pub(super) fn projection(&self) -> Option<Projection> {
        let bounds = self.bounds?;
        let projection = Projection::new(
            self.camera,
            [bounds.size.width.value(), bounds.size.height.value()],
        );
        projection.drawable().then_some(projection)
    }

    pub(super) fn note_pointer(&mut self, tree: &NodeTree, position: LogicalPoint) {
        let Some(node) = self.node else {
            return;
        };
        let Some(hit) = tree.hit_test(position) else {
            return;
        };
        if hit.node == node {
            self.screen_origin = LogicalPoint::new(
                position.x - hit.local_point.x,
                position.y - hit.local_point.y,
            );
        }
    }

    fn local(&self, position: LogicalPoint) -> LogicalPoint {
        LogicalPoint::new(
            position.x - self.screen_origin.x,
            position.y - self.screen_origin.y,
        )
    }

    fn viewport(&self) -> Option<LogicalRect> {
        self.bounds
            .map(|bounds| LogicalRect::from_origin_size(LogicalPoint::ZERO, bounds.size))
    }

    pub(super) fn vessel_at(&mut self, position: LogicalPoint, vessels: &[Vessel]) -> Option<u32> {
        let viewport = self.viewport()?;
        let local = self.local(position);
        if !viewport.contains(local) {
            return None;
        }
        let projection = self.projection()?;
        let canvas_point = [local.x.value(), local.y.value()];
        let points = vessels
            .iter()
            .map(|vessel| (vessel.mmsi, projection.screen(vessel.position)))
            .collect::<Vec<_>>();
        model::hit_test(&points, canvas_point)
    }

    pub(super) fn track_pointer(&mut self, position: LogicalPoint, vessels: &[Vessel]) -> bool {
        let hit = self.vessel_at(position, vessels);
        if hit == self.hovered {
            return false;
        }
        self.hovered = hit;
        true
    }

    pub(super) fn clear_hover(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    pub(super) fn pointer_down(&mut self, position: LogicalPoint) {
        self.pointer = Some(position);
        self.dragging = true;
    }

    pub(super) fn pointer_up(&mut self) {
        self.dragging = false;
    }

    pub(super) fn pointer_move(&mut self, position: LogicalPoint, vessels: &[Vessel]) -> bool {
        let previous = self.pointer.replace(position);
        if self.dragging {
            self.hovered = None;
            let Some(previous) = previous else {
                return true;
            };
            return self.pan(LogicalPoint::new(
                position.x - previous.x,
                position.y - previous.y,
            ));
        }
        self.track_pointer(position, vessels)
    }

    pub(super) fn pan(&mut self, delta: LogicalPoint) -> bool {
        let Some(bounds) = self.bounds else {
            return false;
        };
        let viewport = [bounds.size.width.value(), bounds.size.height.value()];
        let scale = model::fit_px_per_merc(viewport) * self.camera.zoom;
        if !scale.is_finite() || scale <= 0.0 {
            return false;
        }
        self.set_camera(Camera {
            center: [
                self.camera.center[0] - delta.x.value() / scale,
                self.camera.center[1] + delta.y.value() / scale,
            ],
            zoom: self.camera.zoom,
        })
    }

    pub(super) fn zoom_by_wheel(&mut self, position: LogicalPoint, step: f32) -> bool {
        if !step.is_finite() || step == 0.0 {
            return false;
        }
        let factor = if step > 0.0 {
            WHEEL_ZOOM_STEP
        } else {
            1.0 / WHEEL_ZOOM_STEP
        };
        self.zoom_at(position, factor)
    }

    pub(super) fn zoom_by_pinch(&mut self, position: LogicalPoint, delta: f32) -> bool {
        if !delta.is_finite() || delta == 0.0 {
            return false;
        }
        self.zoom_at(position, 1.0 + delta)
    }

    pub(super) fn zoom_at(&mut self, position: LogicalPoint, factor: f32) -> bool {
        let Some(viewport) = self.viewport() else {
            return false;
        };
        let local = self.local(position);
        if !viewport.contains(local) || !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let Some(projection) = self.projection() else {
            return false;
        };
        let canvas_point = [local.x.value(), local.y.value()];
        let anchor = projection.mercator(canvas_point);
        let zoom = (self.camera.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom == self.camera.zoom {
            return false;
        }
        let scale = model::fit_px_per_merc(projection.viewport) * zoom;
        self.set_camera(Camera {
            center: [
                anchor[0] - (canvas_point[0] - projection.viewport[0] / 2.0) / scale,
                anchor[1] + (canvas_point[1] - projection.viewport[1] / 2.0) / scale,
            ],
            zoom,
        })
    }

    pub(super) fn set_camera(&mut self, camera: Camera) -> bool {
        let Some(bounds) = self.bounds else {
            return false;
        };
        let clamped = camera.clamped([bounds.size.width.value(), bounds.size.height.value()]);
        if clamped == self.camera {
            return false;
        }
        self.camera = clamped;
        true
    }

    pub(super) fn attribution_contains(&self, position: LogicalPoint) -> bool {
        let Some(rect) = self.attribution else {
            return false;
        };
        rect.contains(self.local(position))
    }

    pub(super) fn contains(&self, position: LogicalPoint) -> bool {
        self.viewport()
            .is_some_and(|viewport| viewport.contains(self.local(position)))
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.dragging
    }
}

fn tier_metres_per_pixel(tier: usize) -> f32 {
    match tier {
        0 => 1.0,
        1 => model::LAND_TIER_FINE_METRES_PER_PIXEL,
        2 => model::LAND_TIER_MIDDLE_METRES_PER_PIXEL,
        _ => model::LAND_TIER_COARSE_METRES_PER_PIXEL,
    }
}

fn land_transform(projection: Projection) -> Transform {
    let zero = projection.screen([0.0, 0.0]);
    let scale_x = projection.screen([1.0, 0.0])[0] - zero[0];
    let scale_y = projection.screen([0.0, 1.0])[1] - zero[1];
    Transform::scale(scale_x, scale_y).then(Transform::translate(px(zero[0]), px(zero[1])))
}

fn register_layer(app: &mut App, layer: MapLayer) -> Option<GeometryId> {
    match layer {
        MapLayer::Mesh(mesh) => register_mesh(app, &mesh),
        MapLayer::Geometry(desc) => register_geometry(app, desc),
    }
}

fn register_geometry(app: &mut App, desc: GeometryDesc) -> Option<GeometryId> {
    match app.geometry_mut().insert(desc) {
        Ok(id) => Some(id),
        Err(error) => {
            log::warn!("the Strait of Hormuz map could not register a mesh: {error}");
            None
        }
    }
}

fn register_mesh(app: &mut App, mesh: &Mesh) -> Option<GeometryId> {
    if mesh.is_empty() {
        return None;
    }
    let mut vertices = Vec::with_capacity(mesh.vertices.len());
    let mut vertex_bytes = Vec::with_capacity(mesh.vertices.len() * 12);
    for vertex in &mesh.vertices {
        vertices.push([vertex[0], vertex[1]]);
        vertex_bytes.extend_from_slice(&vertex[0].to_le_bytes());
        vertex_bytes.extend_from_slice(&vertex[1].to_le_bytes());
        vertex_bytes.extend_from_slice(&(-1.0f32).to_le_bytes());
    }
    let index_bytes = mesh
        .indices
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect::<Vec<u8>>();
    let desc = GeometryDesc {
        vertex_bytes: Bytes::from(vertex_bytes),
        index_bytes: Bytes::from(index_bytes),
        vertex_stride: GeometryPipeline::Ui.vertex_stride(),
        index_type: IndexType::U32,
        topology: Topology::TriangleList,
        bounds: mesh.bounds,
        pipeline: GeometryPipeline::Ui,
    };
    register_geometry(app, desc)
}

fn label_style(kind: LabelKind, colors: MapColors) -> TextStylePatch {
    let size = match kind {
        LabelKind::Country => COUNTRY_LABEL_TEXT_SIZE,
        LabelKind::City => CITY_LABEL_TEXT_SIZE,
        LabelKind::Water => water_label_text_size(),
    };
    let mut style = TextStylePatch::new(size);
    style.weight = Some(match kind {
        LabelKind::Country => 700,
        LabelKind::City | LabelKind::Water => 400,
    });
    style.slant = Some(match kind {
        LabelKind::Country | LabelKind::Water => TextSlant::Italic,
        LabelKind::City => TextSlant::Normal,
    });
    style.color = Some(match kind {
        LabelKind::Country | LabelKind::City => colors.text,
        LabelKind::Water => colors.muted,
    });
    style
}

fn halo_style(kind: LabelKind, colors: MapColors) -> TextStylePatch {
    let mut style = label_style(kind, colors);
    style.color = Some(colors.halo);
    style
}

fn label_text(translate: &Translate, key: &str, kind: LabelKind) -> SmolStr {
    match kind {
        LabelKind::Country => SmolStr::new(t_smol!(translate, key).to_uppercase()),
        LabelKind::Water | LabelKind::City => t_smol!(translate, key),
    }
}

fn placed_labels(
    app: &mut App,
    text: &mut MapTextCache,
    projection: Projection,
    translate: &Translate,
    colors: MapColors,
) -> Vec<PlacedLabel> {
    let mut sizes: AHashMap<(&'static str, u8), LabelSize> = AHashMap::new();
    for (kind, labels) in [
        (LabelKind::Country, &model::COUNTRY_LABELS[..]),
        (LabelKind::Water, &model::WATER_LABELS[..]),
        (LabelKind::City, &model::CITY_LABELS[..]),
        (LabelKind::City, &model::CITY_LABELS_LATE[..]),
    ] {
        for label in labels {
            let text_value = label_text(translate, label.key, kind);
            let style = label_style(kind, colors);
            let width = text.width(app, &text_value, &style);
            sizes.insert(
                (label.key, label_kind_index(kind)),
                LabelSize {
                    width: width.value(),
                    height: style.size.expect("map labels declare a font size").value(),
                },
            );
        }
    }
    model::place_labels(projection, |label, kind| {
        sizes
            .get(&(label.key, label_kind_index(kind)))
            .copied()
            .unwrap_or(LabelSize {
                width: 0.0,
                height: 0.0,
            })
    })
}

fn label_kind_index(kind: LabelKind) -> u8 {
    match kind {
        LabelKind::Country => 0,
        LabelKind::Water => 1,
        LabelKind::City => 2,
    }
}

fn credit_origin(rect: LogicalRect) -> LogicalPoint {
    LogicalPoint::new(rect.origin.x, rect.origin.y)
}

fn width_of(
    text: &str,
    style: &TextStylePatch,
    app: &mut App,
    cache: &mut MapTextCache,
) -> LogicalPx {
    cache.width(app, text, style)
}

fn small_style(color: Color) -> TextStylePatch {
    let mut style = TextStylePatch::new(UnifiedSize::Small.text_size());
    style.color = Some(color);
    style.line_height = Some(CARD_LINE_RHYTHM);
    style
}

fn push_panel(canvas: &mut Canvas, bounds: LogicalRect, colors: MapColors) {
    let radius = px(4.0)
        .min(bounds.size.width / 2.0)
        .min(bounds.size.height / 2.0);
    canvas.push_quad(Quad {
        bounds,
        corner_radius: [radius; 4],
        paint: QuadPaint::Solid {
            fill: colors.overlay,
            border: Some(Border {
                width: px(1.0),
                color: colors.border,
            }),
        },
    });
}

fn push_line(
    app: &mut App,
    cache: &mut MapTextCache,
    canvas: &mut Canvas,
    text: &str,
    origin: LogicalPoint,
    style: &TextStylePatch,
) {
    let content = cache.content(app, text, style);
    let _ = canvas.push_text(content, origin);
}

fn hover_value_style(rect: LogicalRect) -> Style {
    StyleBuilder::new()
        .absolute()
        .left(rect.origin.x)
        .top(rect.origin.y)
        .width(rect.size.width)
        .height(rect.size.height)
        .overflow_hidden()
        .build()
}

fn hover_value_canvases() -> Vec<(LogicalRect, Canvas)> {
    (0..HOVER_VALUE_ROWS)
        .map(|_| (LogicalRect::default(), Canvas::new(LogicalRect::default())))
        .collect()
}

fn hover_values(details: &VesselDetails, translate: &Translate) -> [SmolStr; 16] {
    let unavailable = t_smol!(translate, "widget.global_shipping_chokepoint.unavailable");
    let text = |value: Option<&SmolStr>| value.cloned().unwrap_or_else(|| unavailable.clone());
    [
        text(details.name.as_ref()),
        SmolStr::new(details.mmsi.as_str()),
        text(details.imo.as_ref()),
        text(details.call_sign.as_ref()),
        details.ship_type.map_or_else(
            || unavailable.clone(),
            |ship_type| t_smol!(translate, ship_type.label_key()),
        ),
        details
            .flag
            .map_or_else(|| unavailable.clone(), SmolStr::new_static),
        text(details.destination.as_ref()),
        text(details.eta.as_ref()),
        text(details.draught.as_ref()),
        text(details.dimensions.as_ref()),
        text(details.speed.as_ref()),
        text(details.course.as_ref()),
        text(details.heading.as_ref()),
        details.nav_status.map_or_else(
            || unavailable.clone(),
            |status| t_smol!(translate, NAV_STATUS_KEYS[usize::from(status.index())]),
        ),
        text(details.updated.as_ref()),
        text(details.static_updated_at.as_ref()),
    ]
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use i18n::{language::codes::LanguageCode, translate::Translate};
    use ui_core::{
        interaction::ScrollConfig,
        math::LogicalSize,
        node::builder::NodeBuilder,
        paint::{primitive::Primitive, style::Clip},
        test_support::record::PrimitiveKind,
    };
    use ui_kit::theme::appearance::Appearance;
    use widget::test_support::{CanvasPrimitive, WidgetTestApp};

    use super::*;
    use crate::model::{MIN_ZOOM, project};

    const PAGE: (f32, f32) = (640.0, 400.0);

    struct CanvasHarness {
        app: WidgetTestApp,
        map: MapCanvas,
        page: NodeId,
    }

    impl CanvasHarness {
        fn sync(&mut self, vessels: &[Vessel], present_types: &[ShipType]) -> bool {
            let translate = self.app.services().translate.clone();
            let picture = MapPicture {
                vessels,
                present_types,
                filter: ShipTypeFilter::All,
                revision: 1,
                zone: 0,
                hover: None,
            };
            let scene = crate::scene::scene().ok();
            let map = &mut self.map;
            self.app
                .with_cx(|cx| map.sync(cx, &picture, scene, &translate))
                .expect("the map syncs")
        }

        fn primitives(&self) -> Vec<CanvasPrimitive> {
            self.app.canvas_primitives(self.node())
        }

        fn sync_hovered(&mut self, vessels: &[Vessel], details: VesselDetails) -> bool {
            let translate = self.app.services().translate.clone();
            let present_types = [ShipType::Tanker];
            let picture = MapPicture {
                vessels,
                present_types: &present_types,
                filter: ShipTypeFilter::All,
                revision: 1,
                zone: 0,
                hover: Some(details),
            };
            let scene = crate::scene::scene().ok();
            let map = &mut self.map;
            self.app
                .with_cx(|cx| map.sync(cx, &picture, scene, &translate))
                .expect("the map syncs")
        }

        fn node(&self) -> NodeId {
            self.map.node().expect("the canvas node was built")
        }

        fn canvas_handle(&self) -> Arc<Canvas> {
            self.app
                .canvas_handle(self.node())
                .expect("the node is a canvas")
        }

        fn bounds(&self) -> LogicalRect {
            self.map.bounds().expect("the map was laid out")
        }
    }

    fn page(app: &mut WidgetTestApp) -> NodeId {
        app.with_cx(|cx| {
            let root = cx.tree().root();
            NodeBuilder::boxed()
                .id("TEST_CHOKEPOINT_MAP_PAGE")
                .style(
                    StyleBuilder::new()
                        .width(px(PAGE.0))
                        .height(px(PAGE.1))
                        .flex_col()
                        .build(),
                )
                .build(cx.tree_mut(), root)
                .expect("the page builds")
        })
    }

    fn harness() -> CanvasHarness {
        let mut app = WidgetTestApp::new();
        let page = page(&mut app);
        let mut map = MapCanvas::new();
        app.with_cx(|cx| map.build(cx, page))
            .expect("the canvas builds");
        app.drain();
        CanvasHarness { app, map, page }
    }

    fn product_translate() -> Translate {
        Translate::new(
            Rc::new(i18n::embedded::load().expect("the embedded locales load")),
            LanguageCode::En,
        )
    }

    fn quantized(rect: LogicalRect) -> LogicalRect {
        LogicalRect::new(
            px(rect.origin.x.value().round()),
            px(rect.origin.y.value().round()),
            px(rect.size.width.value().round()),
            px(rect.size.height.value().round()),
        )
    }

    fn labelled_harness() -> CanvasHarness {
        let mut app = WidgetTestApp::with_translate(product_translate());
        let page = page(&mut app);
        let mut map = MapCanvas::new();
        app.with_cx(|cx| map.build(cx, page))
            .expect("the canvas builds");
        app.drain();
        CanvasHarness { app, map, page }
    }

    fn vessel(mmsi: u32) -> Vessel {
        Vessel {
            mmsi,
            ship_type: ShipType::Tanker,
            position: project(56.3, 26.5),
            cog: 456,
            heading: 87,
        }
    }

    fn geometry_draws(harness: &CanvasHarness) -> usize {
        harness
            .primitives()
            .iter()
            .filter(|primitive| primitive.kind == PrimitiveKind::Geometry)
            .count()
    }

    fn canvas_texts(harness: &CanvasHarness, node: NodeId) -> Vec<(LogicalPoint, SmolStr)> {
        let canvas = harness
            .app
            .canvas_handle(node)
            .expect("the node holds a canvas");
        canvas
            .primitives()
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::Text(text) => Some((text.origin, text.content.text.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_frame_should_clip_to_the_canvas_box_and_paint_the_sea_first() {
        let mut harness = harness();
        harness.sync(&[], &[]);
        harness.app.drain();

        assert_eq!(
            harness.bounds().size,
            LogicalSize::new(px(PAGE.0), px(PAGE.1)),
            "the canvas is laid out in the page it was built into"
        );
        assert!(
            harness.app.visible(harness.page),
            "the canvas is inside the page a pane would have laid out"
        );
        let primitives = harness.primitives();
        let first = primitives.first().expect("the frame painted something");
        assert_eq!(first.kind, PrimitiveKind::Quad, "the sea is the first fill");
        let theme = harness.app.services().theme.theme_for(Appearance::Light);
        assert_eq!(
            first.color,
            Some(theme.role(ui_kit::theme::role::Role::ChartMapOcean))
        );
        assert!(
            primitives
                .iter()
                .any(|primitive| primitive.kind == PrimitiveKind::Geometry
                    || primitive.kind == PrimitiveKind::Text),
            "the map paints its content through the clipped canvas"
        );
        let node = harness.node();
        let clip = harness
            .app
            .tree()
            .parent(node)
            .expect("the map canvas is the clip container's child");
        assert_eq!(
            harness
                .app
                .tree()
                .get(clip)
                .expect("the clip container is alive")
                .clip(),
            Clip::Bounds,
            "the map is clipped by its node box"
        );
        assert_eq!(
            harness
                .app
                .tree()
                .get(clip)
                .expect("the clip container is alive")
                .layout()
                .bounds,
            harness.bounds(),
            "the clip covers exactly the map box the canvas fills"
        );
    }

    #[test]
    fn the_land_should_be_registered_once_and_drawn_per_visible_cell() {
        let mut harness = harness();
        let baseline = harness.app.app().geometry().len();
        harness.sync(&[], &[]);
        harness.app.drain();
        let registered = harness.app.app().geometry().len();
        assert!(
            registered > baseline,
            "the land tier is registered on the first painted frame"
        );
        assert!(
            geometry_draws(&harness) >= 2,
            "the visible cells and the base layers are drawn"
        );

        harness.sync(&[], &[]);
        harness.app.drain();
        assert_eq!(
            harness.app.app().geometry().len(),
            registered,
            "a second frame of the same camera registers nothing new"
        );
    }

    #[test]
    fn a_steady_frame_should_keep_the_canvas_it_painted() {
        let mut harness = harness();
        harness.sync(&[], &[]);
        harness.app.drain();
        let before = harness.canvas_handle();
        let requests = harness.app.frame_requests();

        let rebuilt = harness.sync(&[], &[]);
        harness.app.drain();

        assert!(!rebuilt, "nothing the canvas draws moved");
        assert_eq!(harness.app.frame_requests(), requests, "and nothing asks");
        assert!(
            Arc::ptr_eq(&before, &harness.canvas_handle()),
            "a steady frame keeps the canvas value"
        );
    }

    #[test]
    fn a_vessel_should_be_drawn_and_hit_where_it_is_painted() {
        let mut harness = harness();
        let vessels = [vessel(1)];
        let empty = {
            harness.sync(&vessels, &[ShipType::Tanker]);
            harness.app.drain();
            geometry_draws(&harness)
        };
        assert!(empty > 0);

        let bounds = harness.bounds();
        let projection = Projection::new(
            harness.map.camera(),
            [bounds.size.width.value(), bounds.size.height.value()],
        );
        let at = projection.screen(vessels[0].position);
        let window = LogicalPoint::new(bounds.origin.x + at[0], bounds.origin.y + at[1]);

        assert_eq!(
            harness.map.vessel_at(window, &vessels),
            Some(1),
            "the pointer is resolved against the frame's camera"
        );
        assert_eq!(
            harness.map.vessel_at(
                LogicalPoint::new(window.x + 100.0, window.y + 100.0),
                &vessels
            ),
            None
        );
    }

    #[test]
    fn hovering_a_vessel_should_add_its_ring() {
        let mut harness = harness();
        let vessels = [vessel(1)];
        harness.sync(&vessels, &[ShipType::Tanker]);
        harness.app.drain();
        let without_ring = geometry_draws(&harness);

        let bounds = harness.bounds();
        let projection = Projection::new(
            harness.map.camera(),
            [bounds.size.width.value(), bounds.size.height.value()],
        );
        let at = projection.screen(vessels[0].position);
        let window = LogicalPoint::new(bounds.origin.x + at[0], bounds.origin.y + at[1]);
        assert!(harness.map.track_pointer(window, &vessels));
        harness.sync(&vessels, &[ShipType::Tanker]);
        harness.app.drain();

        assert_eq!(
            geometry_draws(&harness),
            without_ring + 1,
            "the hovered hull gains one ring mesh"
        );
    }

    #[test]
    fn the_hover_card_should_clip_every_value_into_a_segment_of_its_own() {
        let mut harness = labelled_harness();
        let vessels = [vessel(1)];
        harness.sync(&vessels, &[ShipType::Tanker]);
        harness.app.drain();
        let without_card = canvas_texts(&harness, harness.node()).len();

        let details = golden_hover_details(1);
        harness.map.hovered = Some(1);
        harness.sync_hovered(&vessels, details.clone());
        harness.app.drain();

        let translate = product_translate();
        let expected = hover_values(&details, &translate);
        let rects = harness.map.hover_value_rects.clone();
        assert_eq!(rects.len(), HOVER_VALUE_ROWS);
        assert!(
            rects.iter().all(|rect| !rect.size.is_empty()),
            "every clipped value owns a segment: {rects:?}"
        );
        let map_clip = harness
            .map
            .clip
            .expect("the map canvas sits in its clip container");
        let main = canvas_texts(&harness, harness.node());
        let mut segment_texts = 0usize;
        for (index, slot) in harness.map.hover_values.iter().enumerate() {
            let rect = rects[index];
            let container = harness
                .app
                .tree()
                .get(slot.container)
                .expect("the value segment is alive");
            assert_eq!(
                container.clip(),
                Clip::Bounds,
                "segment {index} clips its value to its own box"
            );
            assert_eq!(
                container.layout().bounds,
                quantized(rect),
                "segment {index} covers exactly the value box"
            );
            assert_eq!(
                harness.app.tree().parent(slot.container),
                Some(map_clip),
                "segment {index} lives inside the map's own clip"
            );
            let value = canvas_texts(&harness, slot.canvas);
            assert_eq!(value.len(), 1, "segment {index} holds one text run");
            segment_texts += value.len();
            assert_eq!(
                value[0].0,
                LogicalPoint::ZERO,
                "segment {index} draws in clip-local coordinates"
            );
            assert_eq!(
                value[0].1, expected[index],
                "segment {index} carries the value the card's row measures"
            );
            assert!(
                rect.origin.x >= LogicalPx::ZERO && rect.max().x <= harness.bounds().size.width,
                "segment {index} stays inside the map it is clipped by"
            );
        }
        assert_eq!(
            main.len() - without_card,
            HOVER_KEYS.len() + HOVER_STACKED_KEYS.len(),
            "the card keeps its sixteen labels and the two stacked values unclipped"
        );
        assert_eq!(
            main.len() + segment_texts - without_card,
            HOVER_KEYS.len() * 2,
            "every value of the card is drawn once: the clipped ones in their segments"
        );
        let bounds = harness.bounds();
        let probe = LogicalPoint::new(
            bounds.origin.x + rects[0].origin.x + rects[0].size.width / 2.0,
            bounds.origin.y + rects[0].origin.y + rects[0].size.height / 2.0,
        );
        assert_eq!(
            harness.app.tree().hit_test(probe).map(|hit| hit.node),
            Some(harness.node()),
            "a clipped value segment must not intercept the map's pointer"
        );
    }

    #[test]
    fn zoom_should_keep_the_point_under_the_pointer_and_respect_its_limits() {
        let mut harness = harness();
        harness.sync(&[], &[]);
        harness.app.drain();
        let bounds = harness.bounds();
        let at = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let projection = harness.map.projection().expect("the map has a projection");
        let canvas_point = [
            at.x.value() - bounds.origin.x.value(),
            at.y.value() - bounds.origin.y.value(),
        ];
        let before = projection.mercator(canvas_point);

        assert!(harness.map.zoom_at(at, 1.5));
        let after = harness
            .map
            .projection()
            .expect("the map has a projection")
            .mercator(canvas_point);
        assert!(
            (before[0] - after[0]).abs() < 1e-4 && (before[1] - after[1]).abs() < 1e-4,
            "the anchored point stays where the pointer is"
        );

        assert!(harness.map.zoom_at(at, 10_000.0));
        assert!((harness.map.camera().zoom - MAX_ZOOM).abs() < f32::EPSILON);
        assert!(!harness.map.zoom_at(at, 10_000.0));
        assert!(harness.map.zoom_at(at, 0.1));
        assert!(harness.map.camera().zoom >= MIN_ZOOM);
    }

    #[test]
    fn releasing_the_canvas_should_return_every_registered_mesh() {
        let mut harness = harness();
        let baseline = harness.app.app().geometry().len();
        harness.sync(&[vessel(1)], &[ShipType::Tanker]);
        harness.app.drain();
        assert!(harness.app.app().geometry().len() > baseline);

        let map = &mut harness.map;
        harness.app.with_cx(|cx| map.release(cx));

        assert_eq!(
            harness.app.app().geometry().len(),
            baseline,
            "the canvas returns its land tiers and its per-frame meshes"
        );
    }

    #[test]
    fn a_moved_camera_should_repaint_the_map() {
        let mut harness = harness();
        harness.sync(&[], &[]);
        harness.app.drain();
        let before = harness.canvas_handle();

        assert!(
            harness.map.pan(LogicalPoint::new(px(12.0), px(-8.0))),
            "the camera moved"
        );
        harness.sync(&[], &[]);
        harness.app.drain();

        assert!(
            !Arc::ptr_eq(&before, &harness.canvas_handle()),
            "a moved camera is another canvas, not the one that was drawn before it"
        );
    }

    #[test]
    fn a_painted_frame_should_not_register_the_land_again() {
        let mut harness = harness();
        let baseline = harness.app.app().geometry().len();
        harness.sync(&[], &[]);
        harness.app.drain();
        let registered = harness.app.app().geometry().len();
        assert!(
            registered > baseline,
            "the first painted frame registers the coastline"
        );

        assert!(
            harness.map.pan(LogicalPoint::new(px(12.0), px(-8.0))),
            "the camera moved"
        );
        harness.sync(&[], &[]);
        harness.app.drain();

        assert_eq!(
            harness.app.app().geometry().len(),
            registered,
            "a painted frame re-uses the land tier it registered and swaps only its own meshes"
        );
    }

    #[test]
    fn a_vessel_should_be_drawn_as_its_own_mesh() {
        let mut without_vessel = harness();
        without_vessel.sync(&[], &[]);
        without_vessel.app.drain();
        let without = geometry_draws(&without_vessel);

        let mut with_vessel = harness();
        with_vessel.sync(&[vessel(1)], &[ShipType::Tanker]);
        with_vessel.app.drain();

        assert_eq!(
            geometry_draws(&with_vessel),
            without + 1,
            "the hull is the one more mesh a picture holding a vessel draws"
        );
    }

    #[test]
    fn the_land_should_be_drawn_where_the_projection_puts_it() {
        let mut harness = harness();
        harness.sync(&[], &[]);
        harness.app.drain();

        let bounds = harness.bounds();
        let projection = harness.map.projection().expect("the map has a projection");
        let land = harness
            .map
            .tiers
            .iter()
            .flatten()
            .next()
            .expect("the painted frame registered a land tier");
        let transform = harness
            .canvas_handle()
            .primitives()
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Geometry(draw) if draw.id == land.id => Some(draw.transform),
                _ => None,
            })
            .expect("the registered tier is drawn");

        let zero = projection.screen([0.0, 0.0]);
        let at = transform.apply(LogicalPoint::new(px(0.0), px(0.0)));
        assert!(
            (at.x - (bounds.origin.x + zero[0])).abs() < px(1e-3)
                && (at.y - (bounds.origin.y + zero[1])).abs() < px(1e-3),
            "the land's Mercator origin lands where the projection says: {at:?}"
        );
        let unit = projection.screen([1.0, 1.0]);
        let east = transform.apply(LogicalPoint::new(px(1.0), px(0.0)));
        let north = transform.apply(LogicalPoint::new(px(0.0), px(1.0)));
        assert!(
            (east.x - at.x - (unit[0] - zero[0])).abs() < px(1e-3),
            "one degree east is one projected pixel step to the right"
        );
        assert!(
            (north.y - at.y - (unit[1] - zero[1])).abs() < px(1e-3),
            "one degree north is one projected pixel step up the canvas"
        );
        assert!(
            north.y < at.y,
            "Mercator grows north while the canvas grows down"
        );
    }

    #[test]
    fn every_place_name_should_be_ringed_by_its_halo() {
        let mut harness = labelled_harness();
        harness.sync(&[], &[]);
        harness.app.drain();

        let theme = harness.app.services().theme.theme_for(Appearance::Light);
        let colors = MapColors::resolve(theme);
        let halo_lines = harness
            .map
            .text
            .entries
            .iter()
            .filter(|entry| entry.style.color == Some(colors.halo))
            .collect::<Vec<_>>();
        assert!(
            !halo_lines.is_empty(),
            "a country or city name is shaped for its halo"
        );
        for halo in halo_lines {
            assert!(
                harness
                    .map
                    .text
                    .entries
                    .iter()
                    .any(|entry| entry.text == halo.text && entry.style.color == Some(colors.text)),
                "{} is drawn under its halo",
                halo.text
            );
        }
    }

    fn scroll_page(
        harness: &mut CanvasHarness,
        viewport: (f32, f32),
        content: (f32, f32),
        offset: f32,
    ) {
        let window = harness.app.window();
        let page = harness.page;
        let container = harness.app.with_cx(|cx| {
            let root = cx.tree().root();
            let container = NodeBuilder::boxed()
                .id("TEST_CHOKEPOINT_MAP_SCROLL")
                .style(
                    StyleBuilder::new()
                        .width(px(viewport.0))
                        .height(px(viewport.1))
                        .flex_col()
                        .overflow_hidden()
                        .build(),
                )
                .build(cx.tree_mut(), root)
                .expect("the scroll container builds");
            cx.tree_mut()
                .append_child(container, page)
                .expect("the page moves under the scroll container");
            cx.tree_mut()
                .set_style(
                    page,
                    StyleBuilder::new()
                        .width(px(content.0))
                        .height(px(content.1))
                        .flex_none()
                        .flex_col()
                        .build(),
                )
                .expect("the page takes the taller content box");
            container
        });
        harness.app.drain();
        let handle = harness
            .app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("the container scrolls");
        harness
            .app
            .app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(content.0), px(content.1)))
            .expect("the content size is valid");
        harness
            .app
            .app_mut()
            .scroll_to(&handle, LogicalPoint::new(px(0.0), px(offset)))
            .expect("the offset is valid");
        harness.app.drain();
    }

    #[test]
    fn a_pointer_in_a_scrolled_ancestor_should_still_hit_the_vessel_under_it() {
        let mut harness = harness();
        let vessels = [vessel(1)];
        harness.sync(&vessels, &[ShipType::Tanker]);
        harness.app.drain();
        let offset = 120.0;
        scroll_page(&mut harness, PAGE, (640.0, 900.0), offset);
        harness.sync(&vessels, &[ShipType::Tanker]);
        harness.app.drain();

        let bounds = harness.bounds();
        let projection = Projection::new(
            harness.map.camera(),
            [bounds.size.width.value(), bounds.size.height.value()],
        );
        let at = projection.screen(vessels[0].position);
        let window = LogicalPoint::new(
            bounds.origin.x + at[0],
            bounds.origin.y + at[1] - px(offset),
        );
        assert_ne!(
            window,
            LogicalPoint::new(bounds.origin.x + at[0], bounds.origin.y + at[1]),
            "滚动祖先必须让窗口坐标与画布局部坐标不同"
        );
        let tree = harness.app.tree();
        harness.map.note_pointer(tree, window);
        assert_eq!(
            harness.map.vessel_at(window, &vessels),
            Some(1),
            "指针必须换算到画布局部坐标（不再整体偏移 scroll offset）"
        );
    }

    fn golden_path(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(ui_core::test_support::snapshot::device_dir())
            .join(name)
    }

    fn golden_image(harness: &CanvasHarness, size: (u32, u32), scale: f32) -> Vec<u8> {
        let window = harness.app.window();
        let target = harness
            .app
            .app()
            .window(window)
            .expect("the harness window exists");
        let scale =
            ui_core::math::DevicePixelRatio::new(scale).expect("the golden DPR is a legal ratio");
        ui_core::test_support::pixels::render_offscreen(harness.app.app(), target, size, scale, &[])
            .expect("the offscreen renderer draws the map")
            .rgba8
    }

    fn opaque_rgba(rgba: &[u8]) -> Vec<u8> {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| {
                let alpha = u32::from(pixel[3]);
                let opaque = u32::from(u8::MAX);
                let mix = |channel: u8| -> u8 {
                    u8::try_from((u32::from(channel) * alpha + opaque * (opaque - alpha)) / opaque)
                        .expect("a blended channel fits u8")
                };
                [mix(pixel[0]), mix(pixel[1]), mix(pixel[2]), u8::MAX]
            })
            .collect()
    }

    fn golden(name: &str, drawn: &[u8]) {
        let path = golden_path(name);
        if std::env::var("KYTRIX_CAPTURE_GOLDEN").is_ok() {
            std::fs::create_dir_all(path.parent().expect("the golden path has a directory"))
                .expect("the golden directory is writable");
            std::fs::write(&path, drawn).expect("the golden file is writable");
        }
        let expected = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "{name}: no golden for device `{}` at {}: {error} (capture it with KYTRIX_CAPTURE_GOLDEN=1 on that device)",
                ui_core::test_support::snapshot::device_dir(),
                path.display()
            )
        });
        assert_eq!(
            drawn.len(),
            expected.len(),
            "{name}: the golden size must match the readback"
        );
        let raw_differing = drawn
            .iter()
            .zip(&expected)
            .filter(|(drawn, reference)| drawn != reference)
            .count();
        let mut raw_pixels = 0usize;
        let mut raw_visible_pixels = 0usize;
        for (drawn, reference) in drawn
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0.iter())
        {
            if drawn == reference {
                continue;
            }
            raw_pixels += 1;
            if drawn[3] != 0 || reference[3] != 0 {
                raw_visible_pixels += 1;
            }
        }
        let drawn = opaque_rgba(drawn);
        let expected = opaque_rgba(&expected);
        let differing = drawn
            .iter()
            .zip(&expected)
            .filter(|(drawn, reference)| drawn != reference)
            .count();
        eprintln!(
            "{name}: compared {} bytes, raw differing {raw_differing} bytes in {raw_pixels} pixels ({raw_visible_pixels} with coverage), differing over an opaque background {differing}",
            expected.len()
        );
        assert_eq!(
            raw_visible_pixels, 0,
            "{name}: a raw difference must stay inside fully transparent pixels"
        );
        assert_eq!(
            differing, 0,
            "{name}: the map pixels differ from the reference implementation"
        );
    }

    fn golden_hover_details(mmsi: u32) -> VesselDetails {
        VesselDetails {
            name: Some(SmolStr::new_static("MV Horizon")),
            mmsi: format_smolstr!("{mmsi}"),
            imo: Some(SmolStr::new_static("9123456")),
            call_sign: Some(SmolStr::new_static("TESTFLAG")),
            ship_type: Some(ShipType::Tanker),
            flag: Some("PA"),
            destination: Some(SmolStr::new_static("JEBEL ALI")),
            eta: Some(SmolStr::new_static("01-02 03:04")),
            draught: Some(SmolStr::new_static("9.5 m")),
            dimensions: Some(SmolStr::new_static("180 × 32 m")),
            speed: Some(SmolStr::new_static("12.4 kn")),
            course: Some(SmolStr::new_static("87.0°")),
            heading: Some(SmolStr::new_static("87°")),
            nav_status: None,
            updated: Some(SmolStr::new_static("2026-01-02 03:04:05")),
            static_updated_at: Some(SmolStr::new_static("2026-01-03 04:05:06")),
        }
    }

    #[test]
    fn b1w3_map_pixels_should_match_the_reference_implementation() {
        let mut plain = labelled_harness();
        let vessels = [vessel(1)];
        plain.sync(&vessels, &[ShipType::Tanker]);
        plain.app.drain();
        golden(
            "chokepoint_map_800x600_dpr1.rgba",
            &golden_image(&plain, (800, 600), 1.0),
        );

        let mut hovered = labelled_harness();
        let details = golden_hover_details(1);
        hovered.map.hovered = Some(1);
        let translate = hovered.app.services().translate.clone();
        let present_types = [ShipType::Tanker];
        let picture = MapPicture {
            vessels: &vessels,
            present_types: &present_types,
            filter: ShipTypeFilter::All,
            revision: 1,
            zone: 0,
            hover: Some(details),
        };
        let scene = crate::scene::scene().ok();
        let map = &mut hovered.map;
        hovered
            .app
            .with_cx(|cx| map.sync(cx, &picture, scene, &translate))
            .expect("the map syncs");
        hovered.app.drain();
        golden(
            "chokepoint_map_800x600_dpr1_hover.rgba",
            &golden_image(&hovered, (800, 600), 1.0),
        );
    }
    fn set_dpr(harness: &mut CanvasHarness, dpr: f32) {
        let window = harness.app.window();
        harness
            .app
            .app_mut()
            .window_mut(window)
            .expect("the harness window exists")
            .set_device_pixel_ratio(
                ui_core::math::DevicePixelRatio::new(dpr).expect("the golden DPR is a legal ratio"),
            );
        harness.app.drain();
    }

    #[test]
    fn b1w3_map_dpr_1_25_pixels_should_match_the_reference_implementation() {
        let mut scaled = labelled_harness();
        let vessels = [vessel(1)];
        scaled.sync(&vessels, &[ShipType::Tanker]);
        scaled.app.drain();
        set_dpr(&mut scaled, 1.25);
        scaled.sync(&vessels, &[ShipType::Tanker]);
        scaled.app.drain();
        golden(
            "chokepoint_map_800x600_dpr1_25.rgba",
            &golden_image(&scaled, (1000, 750), 1.25),
        );
    }
}
