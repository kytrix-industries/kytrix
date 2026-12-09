use std::time::Duration;

use ahash::AHashMap;
use i18n::t_smol;
use kytrix_service_provider::service::{
    engine::{ErrorCode, KytrixServiceError},
    global_shipping_chokepoint::{
        GlobalShippingChokepointPosition, GlobalShippingChokepointShip,
        GlobalShippingChokepointUpdate,
    },
};
use network::transport::error::{TransportError, UpgradeFailure};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui_kit::kit::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

use crate::{
    scene::{Piece, SceneError},
    ship::{SHIP_TYPE_COUNT, SHIP_TYPES, ShipType, ShipTypeFilter},
};

pub const MAP_WEST: f32 = 47.802;
pub const MAP_EAST: f32 = 61.875;
pub const MAP_SOUTH: f32 = 21.443;
pub const MAP_NORTH: f32 = 30.042;

pub const GRID_COLS: u32 = 64;
pub const GRID_ROWS: u32 = 32;

pub const ROAD_COARSE_TOLERANCE_DEGREES: f32 = 0.008;
pub const ROAD_MIDDLE_TOLERANCE_DEGREES: f32 = 0.004;
const ROAD_METRES_PER_DEGREE: f32 = 111_320.0;
pub const ROAD_WORST_CASE_AT_THRESHOLD_PX: f32 = 1.2;

pub const ROAD_COARSE_METRES_PER_PIXEL: f32 =
    ROAD_COARSE_TOLERANCE_DEGREES * ROAD_METRES_PER_DEGREE / ROAD_WORST_CASE_AT_THRESHOLD_PX;
pub const ROAD_MIDDLE_METRES_PER_PIXEL: f32 =
    ROAD_MIDDLE_TOLERANCE_DEGREES * ROAD_METRES_PER_DEGREE / ROAD_WORST_CASE_AT_THRESHOLD_PX;

pub const MIN_ZOOM: f32 = 1.0;
pub const MAX_ZOOM: f32 = 4.0;
pub const WHEEL_ZOOM_STEP: f32 = 1.15;
pub const ROAD_PRIMARY_ZOOM: f32 = MAX_ZOOM;

pub const LAND_TIERS: usize = 4;
pub const LAND_TIER_COARSE_METRES_PER_PIXEL: f32 = 911.0;
pub const LAND_TIER_MIDDLE_METRES_PER_PIXEL: f32 = 450.0;
pub const LAND_TIER_FINE_METRES_PER_PIXEL: f32 = 288.0;

pub const ROAD_PRIMARY: u8 = 1 << 0;
pub const ROAD_MIDDLE: u8 = 1 << 1;
pub const ROAD_COARSE: u8 = 1 << 2;
pub const ROAD_SHORT_CHAIN: u8 = 1 << 3;
pub const ROAD_SHORT_CHAIN_METRES_PER_PIXEL: f32 = 628.0;

pub const HIT_RADIUS_PX: f32 = 8.0;
pub const STALE_AFTER: Duration = Duration::from_secs(300);

pub const ATTRIBUTION_URL: &str = "https://www.openstreetmap.org/copyright";

pub const SOG_UNAVAILABLE: u32 = 1_023;
pub const COG_UNAVAILABLE: u32 = 3_600;
pub const HEADING_UNAVAILABLE: u32 = 511;
const NAV_STATUS_UNDEFINED: u8 = 15;

pub const HOVER_FIELD_KEYS: [&str; 16] = [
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

pub const NAV_STATUS_KEYS: [&str; 15] = [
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

pub fn land_tier(metres_per_pixel: f32) -> usize {
    if metres_per_pixel.is_nan() || metres_per_pixel <= 0.0 {
        0
    } else if metres_per_pixel >= LAND_TIER_COARSE_METRES_PER_PIXEL {
        3
    } else if metres_per_pixel >= LAND_TIER_MIDDLE_METRES_PER_PIXEL {
        2
    } else if metres_per_pixel >= LAND_TIER_FINE_METRES_PER_PIXEL {
        1
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoadFilter {
    CoarseCopy,
    MiddleCopy,
    MiddleCopyAndPrimary,
    FineCopy,
    FineCopyAndPrimary,
}

pub fn road_filter(metres_per_pixel: f32, zoom: f32) -> RoadFilter {
    let primary = zoom >= ROAD_PRIMARY_ZOOM;
    if metres_per_pixel >= ROAD_COARSE_METRES_PER_PIXEL {
        RoadFilter::CoarseCopy
    } else if metres_per_pixel >= ROAD_MIDDLE_METRES_PER_PIXEL {
        if primary {
            RoadFilter::MiddleCopyAndPrimary
        } else {
            RoadFilter::MiddleCopy
        }
    } else if primary {
        RoadFilter::FineCopyAndPrimary
    } else {
        RoadFilter::FineCopy
    }
}

pub fn road_path(filter: RoadFilter, piece: &Piece, metres_per_pixel: f32) -> Option<usize> {
    if piece.flags & ROAD_SHORT_CHAIN != 0 && metres_per_pixel > ROAD_SHORT_CHAIN_METRES_PER_PIXEL {
        return None;
    }
    if piece.flags & ROAD_COARSE != 0 {
        return (filter == RoadFilter::CoarseCopy).then_some(0);
    }
    if piece.flags & ROAD_MIDDLE != 0 {
        return matches!(
            filter,
            RoadFilter::MiddleCopy | RoadFilter::MiddleCopyAndPrimary
        )
        .then_some(0);
    }
    if piece.flags & ROAD_PRIMARY != 0 {
        return matches!(
            filter,
            RoadFilter::MiddleCopyAndPrimary | RoadFilter::FineCopyAndPrimary
        )
        .then_some(1);
    }
    if matches!(
        filter,
        RoadFilter::CoarseCopy | RoadFilter::MiddleCopy | RoadFilter::MiddleCopyAndPrimary
    ) {
        return None;
    }
    Some(0)
}

#[derive(Clone, Copy, Debug)]
pub struct MapLabel {
    pub key: &'static str,
    pub at: [f32; 2],
}

pub const COUNTRY_LABELS: [MapLabel; 5] = [
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.country.iran",
        at: [53.2, 27.85],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.country.oman",
        at: [56.6, 22.9],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.country.uae",
        at: [54.4, 23.6],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.country.qatar",
        at: [51.05, 24.85],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.country.bahrain",
        at: [50.55, 26.05],
    },
];

pub const CITY_LABELS: [MapLabel; 30] = [
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.dubai",
        at: [55.27, 25.20],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.abu_dhabi",
        at: [54.37, 24.45],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.jebel_ali",
        at: [55.03, 25.01],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.sharjah",
        at: [55.40, 25.35],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.doha",
        at: [51.53, 25.29],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.dammam",
        at: [50.10, 26.43],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.bandar_abbas",
        at: [56.27, 27.18],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.fujairah",
        at: [56.35, 25.12],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.ras_al_khaimah",
        at: [55.95, 25.79],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.muscat",
        at: [58.40, 23.60],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.al_jubayl",
        at: [49.65, 27.00],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.chabahar",
        at: [60.62, 25.29],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.khasab",
        at: [56.25, 26.18],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.qeshm",
        at: [55.95, 26.95],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.bandar_lengeh",
        at: [55.45, 26.55],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.sur",
        at: [59.53, 22.57],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.khor_fakkan",
        at: [56.36, 25.34],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.ajman",
        at: [55.51, 25.40],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.ras_tanura",
        at: [50.16, 26.65],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.ras_laffan",
        at: [51.55, 25.90],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.sohar",
        at: [56.75, 24.35],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.mesaieed",
        at: [51.55, 24.98],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.al_hofuf",
        at: [49.59, 25.36],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.al_ain",
        at: [55.74, 24.21],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.ruwais",
        at: [52.73, 24.11],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.bushehr",
        at: [50.84, 28.92],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.asaluyeh",
        at: [52.61, 27.48],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.jask",
        at: [57.77, 25.64],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.kish",
        at: [53.98, 26.53],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.city.barka",
        at: [57.89, 23.68],
    },
];

pub const CITY_LABELS_LATE: [MapLabel; 1] = [MapLabel {
    key: "widget.global_shipping_chokepoint.label.city.manama",
    at: [50.58, 26.22],
}];

pub const WATER_LABELS: [MapLabel; 2] = [
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.water.persian_gulf",
        at: [51.5, 26.6],
    },
    MapLabel {
        key: "widget.global_shipping_chokepoint.label.water.gulf_of_oman",
        at: [58.6, 24.9],
    },
];

pub fn project(longitude: f32, latitude: f32) -> [f32; 2] {
    [
        longitude.to_radians(),
        (std::f32::consts::FRAC_PI_4 + latitude.to_radians() / 2.0)
            .tan()
            .ln(),
    ]
}

pub fn mercator_bounds() -> [f32; 4] {
    let [west, south] = project(MAP_WEST, MAP_SOUTH);
    let [east, north] = project(MAP_EAST, MAP_NORTH);
    [west, south, east, north]
}

pub fn latitude_of(mercator_y: f32) -> f32 {
    (2.0 * mercator_y.exp().atan() - std::f32::consts::FRAC_PI_2).to_degrees()
}

pub fn fit_px_per_merc(viewport: [f32; 2]) -> f32 {
    let [width, height] = viewport;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let [west, south, east, north] = mercator_bounds();
    (width / (east - west)).max(height / (north - south))
}

const MAP_SCALE_LATITUDE: f32 = (MAP_SOUTH + MAP_NORTH) / 2.0;

pub fn metres_per_pixel(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        return 0.0;
    }
    const EARTH_RADIUS_M: f32 = 6_371_008.8;
    EARTH_RADIUS_M * MAP_SCALE_LATITUDE.to_radians().cos() / scale
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CellSpan {
    pub col_start: u32,
    pub col_end: u32,
    pub row_start: u32,
    pub row_end: u32,
}

impl CellSpan {
    const EMPTY: Self = Self {
        col_start: 1,
        col_end: 0,
        row_start: 1,
        row_end: 0,
    };

    pub fn is_empty(self) -> bool {
        self.col_start > self.col_end || self.row_start > self.row_end
    }

    pub fn indices(self) -> impl Iterator<Item = u32> {
        (self.row_start..=self.row_end).flat_map(move |row| {
            (self.col_start..=self.col_end).map(move |col| row * GRID_COLS + col)
        })
    }

    pub fn grown(self) -> Self {
        if self.is_empty() {
            return self;
        }
        Self {
            col_start: self.col_start.saturating_sub(1),
            col_end: self.col_end.saturating_add(1).min(GRID_COLS - 1),
            row_start: self.row_start.saturating_sub(1),
            row_end: self.row_end.saturating_add(1).min(GRID_ROWS - 1),
        }
    }
}

pub fn visible_cells(visible: [f32; 4]) -> CellSpan {
    let [west, _, east, _] = mercator_bounds();
    if !visible.iter().all(|edge| edge.is_finite()) {
        return CellSpan::EMPTY;
    }
    let Some((col_start, col_end)) = cell_range(visible[0], visible[2], west, east, GRID_COLS)
    else {
        return CellSpan::EMPTY;
    };
    let Some((row_start, row_end)) = cell_range(
        latitude_of(visible[1]),
        latitude_of(visible[3]),
        MAP_SOUTH,
        MAP_NORTH,
        GRID_ROWS,
    ) else {
        return CellSpan::EMPTY;
    };
    CellSpan {
        col_start,
        col_end,
        row_start,
        row_end,
    }
}

fn cell_range(low: f32, high: f32, map_low: f32, map_high: f32, cells: u32) -> Option<(u32, u32)> {
    if !low.is_finite() || !high.is_finite() || high < low {
        return None;
    }
    if low > map_high || high < map_low {
        return None;
    }
    let last = cells as f32 - 1.0;
    let per_cell = cells as f32 / (map_high - map_low);
    let first = ((low - map_low) * per_cell).floor().clamp(0.0, last);
    let reached = (((high - map_low) * per_cell).ceil() - 1.0).clamp(0.0, last);
    let reached = reached.max(first);
    Some((first as u32, reached as u32))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub center: [f32; 2],
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center: map_center(),
            zoom: MIN_ZOOM,
        }
    }
}

impl Camera {
    pub fn clamped(self, viewport: [f32; 2]) -> Self {
        let zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let scale = fit_px_per_merc(viewport) * zoom;
        let mut camera = Self {
            center: self.center,
            zoom,
        };
        if !scale.is_finite() || scale <= 0.0 {
            camera.center = map_center();
            return camera;
        }
        let [west, south, east, north] = mercator_bounds();
        let half = [viewport[0] / (2.0 * scale), viewport[1] / (2.0 * scale)];
        camera.center = [
            clamp_center(camera.center[0], half[0], west, east),
            clamp_center(camera.center[1], half[1], south, north),
        ];
        camera
    }

    pub fn panned(self, delta_px: [f32; 2], viewport: [f32; 2]) -> Self {
        let scale = fit_px_per_merc(viewport) * self.zoom;
        if !scale.is_finite() || scale <= 0.0 {
            return self;
        }
        Self {
            center: [
                self.center[0] - delta_px[0] / scale,
                self.center[1] + delta_px[1] / scale,
            ],
            zoom: self.zoom,
        }
        .clamped(viewport)
    }

    pub fn zoomed_at(self, local_point: [f32; 2], factor: f32, viewport: [f32; 2]) -> Self {
        if !factor.is_finite() || factor <= 0.0 {
            return self;
        }
        let projection = Projection::new(self, viewport);
        if !projection.drawable() {
            return self;
        }
        let anchor = projection.mercator(local_point);
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (zoom - self.zoom).abs() < 1e-6 {
            return self;
        }
        let scale = fit_px_per_merc(viewport) * zoom;
        Self {
            center: [
                anchor[0] - (local_point[0] - viewport[0] / 2.0) / scale,
                anchor[1] + (local_point[1] - viewport[1] / 2.0) / scale,
            ],
            zoom,
        }
        .clamped(viewport)
    }

    pub fn is_default_for(self, viewport: [f32; 2]) -> bool {
        let base = Self::default().clamped(viewport);
        (self.zoom - base.zoom).abs() < 1e-3
            && (self.center[0] - base.center[0]).abs() < 1e-4
            && (self.center[1] - base.center[1]).abs() < 1e-4
    }
}

pub fn map_center() -> [f32; 2] {
    let [west, south, east, north] = mercator_bounds();
    [(west + east) / 2.0, (south + north) / 2.0]
}

fn clamp_center(center: f32, half: f32, low: f32, high: f32) -> f32 {
    let (low_edge, high_edge) = (low + half, high - half);
    if low_edge >= high_edge {
        (low + high) / 2.0
    } else {
        center.clamp(low_edge, high_edge)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Projection {
    center: [f32; 2],
    scale: f32,
    pub viewport: [f32; 2],
    pub zoom: f32,
}

impl Projection {
    pub fn new(camera: Camera, viewport: [f32; 2]) -> Self {
        Self {
            center: camera.center,
            scale: fit_px_per_merc(viewport) * camera.zoom,
            viewport,
            zoom: camera.zoom,
        }
    }

    pub fn drawable(self) -> bool {
        self.scale.is_finite()
            && self.scale > 0.0
            && self.viewport[0] > 0.0
            && self.viewport[1] > 0.0
    }

    pub fn screen(self, mercator: [f32; 2]) -> [f32; 2] {
        [
            (mercator[0] - self.center[0]) * self.scale + self.viewport[0] / 2.0,
            (self.center[1] - mercator[1]) * self.scale + self.viewport[1] / 2.0,
        ]
    }

    pub fn mercator(self, canvas: [f32; 2]) -> [f32; 2] {
        if !self.drawable() {
            return self.center;
        }
        [
            self.center[0] + (canvas[0] - self.viewport[0] / 2.0) / self.scale,
            self.center[1] - (canvas[1] - self.viewport[1] / 2.0) / self.scale,
        ]
    }

    pub fn visible_mercator(self) -> [f32; 4] {
        let half = [
            self.viewport[0] / (2.0 * self.scale),
            self.viewport[1] / (2.0 * self.scale),
        ];
        [
            self.center[0] - half[0],
            self.center[1] - half[1],
            self.center[0] + half[0],
            self.center[1] + half[1],
        ]
    }

    pub fn metres_per_pixel(self) -> f32 {
        metres_per_pixel(self.scale)
    }

    pub fn near_screen(self, canvas: [f32; 2], margin: f32) -> bool {
        canvas[0] >= -margin
            && canvas[0] <= self.viewport[0] + margin
            && canvas[1] >= -margin
            && canvas[1] <= self.viewport[1] + margin
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LabelKind {
    Country,
    Water,
    City,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedLabel {
    pub kind: LabelKind,
    pub key: &'static str,
    pub at: [f32; 2],
    pub size: LabelSize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelSize {
    pub width: f32,
    pub height: f32,
}

pub const LABEL_GAP_PX: f32 = 6.0;
pub const CITY_LABEL_LATE_ZOOM: f32 = 1.6;

pub fn place_labels(
    projection: Projection,
    measure: impl Fn(&MapLabel, LabelKind) -> LabelSize,
) -> Vec<PlacedLabel> {
    let late: &[MapLabel] = if projection.zoom >= CITY_LABEL_LATE_ZOOM {
        &CITY_LABELS_LATE[..]
    } else {
        &[]
    };
    let layers: [(LabelKind, &[MapLabel]); 4] = [
        (LabelKind::Country, &COUNTRY_LABELS[..]),
        (LabelKind::Water, &WATER_LABELS[..]),
        (LabelKind::City, &CITY_LABELS[..]),
        (LabelKind::City, late),
    ];
    let capacity = COUNTRY_LABELS.len() + WATER_LABELS.len() + CITY_LABELS.len() + late.len();
    let mut placed: Vec<PlacedLabel> = Vec::with_capacity(capacity);
    let mut boxes: Vec<[f32; 4]> = Vec::with_capacity(capacity);
    let [width, height] = projection.viewport;

    for (kind, labels) in layers {
        for label in labels {
            let at = projection.screen(project(label.at[0], label.at[1]));
            let size = measure(label, kind);
            let rect = [
                at[0] - size.width / 2.0,
                at[1] - size.height / 2.0,
                at[0] + size.width / 2.0,
                at[1] + size.height / 2.0,
            ];
            let inside = rect[0] >= LABEL_GAP_PX
                && rect[2] <= width - LABEL_GAP_PX
                && rect[1] >= LABEL_GAP_PX
                && rect[3] <= height - LABEL_GAP_PX;
            if !inside {
                continue;
            }
            let crowded = boxes.iter().any(|other| {
                let [left, top, right, bottom] = *other;
                !(right + LABEL_GAP_PX <= rect[0]
                    || rect[2] + LABEL_GAP_PX <= left
                    || bottom + LABEL_GAP_PX <= rect[1]
                    || rect[3] + LABEL_GAP_PX <= top)
            });
            if crowded {
                continue;
            }
            boxes.push(rect);
            placed.push(PlacedLabel {
                kind,
                key: label.key,
                at,
                size,
            });
        }
    }
    placed
}

pub const ITU_MID_FLAGS: &[(u32, &str)] = &[
    (205, "BE"),
    (209, "CY"),
    (210, "CY"),
    (211, "DE"),
    (212, "CY"),
    (215, "MT"),
    (218, "DE"),
    (219, "DK"),
    (220, "DK"),
    (224, "ES"),
    (225, "ES"),
    (226, "FR"),
    (227, "FR"),
    (228, "FR"),
    (229, "MT"),
    (230, "FI"),
    (231, "FO"),
    (232, "IM"),
    (233, "GB"),
    (234, "GB"),
    (235, "GB"),
    (236, "GI"),
    (237, "GR"),
    (238, "HR"),
    (239, "GR"),
    (240, "GR"),
    (241, "GR"),
    (244, "NL"),
    (245, "NL"),
    (246, "NL"),
    (247, "IT"),
    (248, "MT"),
    (249, "MT"),
    (250, "IE"),
    (251, "IS"),
    (256, "MT"),
    (257, "NO"),
    (258, "NO"),
    (259, "NO"),
    (261, "PL"),
    (263, "PT"),
    (265, "SE"),
    (266, "SE"),
    (269, "CH"),
    (271, "TR"),
    (272, "UA"),
    (273, "RU"),
    (275, "LV"),
    (276, "EE"),
    (277, "LT"),
    (303, "US"),
    (304, "AG"),
    (305, "AG"),
    (308, "BS"),
    (309, "BS"),
    (310, "BM"),
    (311, "BS"),
    (316, "CA"),
    (319, "KY"),
    (338, "US"),
    (345, "MX"),
    (351, "PA"),
    (352, "PA"),
    (353, "PA"),
    (354, "PA"),
    (355, "PA"),
    (356, "PA"),
    (357, "PA"),
    (366, "US"),
    (367, "US"),
    (368, "US"),
    (369, "US"),
    (370, "PA"),
    (371, "PA"),
    (372, "PA"),
    (373, "PA"),
    (403, "SA"),
    (405, "BD"),
    (408, "BH"),
    (412, "CN"),
    (413, "CN"),
    (414, "CN"),
    (416, "TW"),
    (417, "LK"),
    (419, "IN"),
    (422, "IR"),
    (423, "AZ"),
    (425, "IQ"),
    (428, "IL"),
    (431, "JP"),
    (432, "JP"),
    (436, "KZ"),
    (440, "KR"),
    (441, "KR"),
    (445, "KP"),
    (447, "KW"),
    (450, "LB"),
    (455, "MV"),
    (461, "OM"),
    (463, "PK"),
    (466, "QA"),
    (470, "AE"),
    (471, "AE"),
    (473, "YE"),
    (477, "HK"),
    (503, "AU"),
    (512, "NZ"),
    (525, "ID"),
    (533, "MY"),
    (538, "MH"),
    (548, "PH"),
    (563, "SG"),
    (564, "SG"),
    (565, "SG"),
    (566, "SG"),
    (567, "TH"),
    (574, "VN"),
    (576, "VU"),
    (601, "ZA"),
    (603, "AO"),
    (605, "DZ"),
    (622, "EG"),
    (636, "LR"),
    (637, "LR"),
    (642, "LY"),
    (645, "MU"),
    (657, "NG"),
    (663, "SN"),
    (664, "SC"),
    (672, "TN"),
];

pub fn flag_for_mid(mid: u32) -> Option<&'static str> {
    ITU_MID_FLAGS
        .binary_search_by_key(&mid, |(candidate, _)| *candidate)
        .ok()
        .map(|index| ITU_MID_FLAGS[index].1)
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NavStatus(u8);

impl NavStatus {
    pub const fn index(self) -> u8 {
        self.0
    }
}

pub fn nav_status_of(nav_status: u32) -> Option<NavStatus> {
    u8::try_from(nav_status)
        .ok()
        .filter(|status| *status < NAV_STATUS_UNDEFINED)
        .map(NavStatus)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vessel {
    pub mmsi: u32,
    pub ship_type: ShipType,
    pub position: [f32; 2],
    pub sog: u32,
    pub cog: u32,
    pub heading: u32,
}

impl Vessel {
    pub fn facing(self) -> f32 {
        if self.cog != COG_UNAVAILABLE {
            self.cog as f32 / 10.0
        } else if self.heading != HEADING_UNAVAILABLE {
            self.heading as f32
        } else {
            0.0
        }
    }

    pub const fn is_directional(self) -> bool {
        !matches!(self.ship_type, ShipType::Unknown)
            && self.sog != 0
            && (self.cog != COG_UNAVAILABLE || self.heading != HEADING_UNAVAILABLE)
    }
}

pub fn present_ship_types(vessels: &[Vessel]) -> Vec<ShipType> {
    let mut present = [false; SHIP_TYPE_COUNT];
    for vessel in vessels {
        present[vessel.ship_type.index()] = true;
    }
    SHIP_TYPES
        .iter()
        .copied()
        .filter(|ship_type| present[ship_type.index()])
        .collect()
}

pub fn count_by_ship_type(vessels: &[Vessel]) -> [usize; SHIP_TYPE_COUNT] {
    let mut counts = [0usize; SHIP_TYPE_COUNT];
    for vessel in vessels {
        counts[vessel.ship_type.index()] += 1;
    }
    counts
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VesselDetails {
    pub name: Option<SmolStr>,
    pub mmsi: SmolStr,
    pub imo: Option<SmolStr>,
    pub call_sign: Option<SmolStr>,
    pub ship_type: Option<ShipType>,
    pub flag: Option<&'static str>,
    pub destination: Option<SmolStr>,
    pub eta: Option<SmolStr>,
    pub draught: Option<SmolStr>,
    pub dimensions: Option<SmolStr>,
    pub speed: Option<SmolStr>,
    pub course: Option<SmolStr>,
    pub heading: Option<SmolStr>,
    pub nav_status: Option<NavStatus>,
    pub updated: Option<SmolStr>,
    pub static_updated_at: Option<SmolStr>,
}

impl VesselDetails {
    pub fn new(
        mmsi: u32,
        ship: Option<&GlobalShippingChokepointShip>,
        position: &GlobalShippingChokepointPosition,
        zone: UtcOffset,
    ) -> Self {
        Self {
            name: ship.map(|ship| {
                if ship.name.is_empty() {
                    format_smolstr!("{mmsi}")
                } else {
                    ship.name.clone()
                }
            }),
            mmsi: format_smolstr!("{mmsi}"),
            imo: ship.and_then(|ship| (ship.imo != 0).then(|| format_smolstr!("{}", ship.imo))),
            call_sign: ship
                .and_then(|ship| (!ship.call_sign.is_empty()).then(|| ship.call_sign.clone())),
            ship_type: ship.map(|ship| ShipType::from_code(ship.ship_type)),
            flag: ship.and_then(|ship| flag_for_mid(ship.flag_mid)),
            destination: ship
                .and_then(|ship| (!ship.destination.is_empty()).then(|| ship.destination.clone())),
            eta: ship.and_then(|ship| {
                let carries_eta = ship.eta_month != 0
                    || ship.eta_day != 0
                    || ship.eta_hour != 0
                    || ship.eta_minute != 0;
                carries_eta.then(|| {
                    format_smolstr!(
                        "{:02}-{:02} {:02}:{:02}",
                        ship.eta_month,
                        ship.eta_day,
                        ship.eta_hour,
                        ship.eta_minute
                    )
                })
            }),
            draught: ship.and_then(|ship| {
                (ship.draught != 0)
                    .then(|| format_smolstr!("{}.{} m", ship.draught / 10, ship.draught % 10))
            }),
            dimensions: ship.and_then(|ship| {
                let length = ship.dim_to_bow.saturating_add(ship.dim_to_stern);
                let breadth = ship.dim_to_port.saturating_add(ship.dim_to_starboard);
                (length != 0 || breadth != 0).then(|| format_smolstr!("{length} × {breadth} m"))
            }),
            speed: (position.sog != SOG_UNAVAILABLE)
                .then(|| format_smolstr!("{}.{} kn", position.sog / 10, position.sog % 10)),
            course: (position.cog != COG_UNAVAILABLE)
                .then(|| format_smolstr!("{}.{}°", position.cog / 10, position.cog % 10)),
            heading: (position.heading != HEADING_UNAVAILABLE)
                .then(|| format_smolstr!("{}°", position.heading)),
            nav_status: nav_status_of(position.nav_status),
            updated: format_timestamp(position.last_update, zone),
            static_updated_at: ship.and_then(|ship| format_timestamp(ship.static_updated_at, zone)),
        }
    }

    pub fn hover_rows(&self, lang: &LanguageState) -> [(SmolStr, SmolStr); 16] {
        let unavailable = lang.text("widget.global_shipping_chokepoint.unavailable");
        let text = |value: Option<&SmolStr>| value.cloned().unwrap_or_else(|| unavailable.clone());
        let values = [
            text(self.name.as_ref()),
            self.mmsi.clone(),
            text(self.imo.as_ref()),
            text(self.call_sign.as_ref()),
            self.ship_type.map_or_else(
                || unavailable.clone(),
                |ship_type| lang.text(ship_type.label_key()),
            ),
            self.flag
                .map_or_else(|| unavailable.clone(), SmolStr::new_static),
            text(self.destination.as_ref()),
            text(self.eta.as_ref()),
            text(self.draught.as_ref()),
            text(self.dimensions.as_ref()),
            text(self.speed.as_ref()),
            text(self.course.as_ref()),
            text(self.heading.as_ref()),
            self.nav_status.map_or_else(
                || unavailable.clone(),
                |status| lang.text(NAV_STATUS_KEYS[usize::from(status.index())]),
            ),
            text(self.updated.as_ref()),
            text(self.static_updated_at.as_ref()),
        ];
        std::array::from_fn(|index| (lang.text(HOVER_FIELD_KEYS[index]), values[index].clone()))
    }
}

pub fn format_timestamp(timestamp: i64, zone: UtcOffset) -> Option<SmolStr> {
    if timestamp == 0 {
        return None;
    }
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000)
        .ok()?
        .checked_to_offset(zone)
        .map(|dt| {
            format_smolstr!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                dt.year(),
                u8::from(dt.month()),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        })
}

#[derive(Clone, Debug)]
pub struct VesselStore {
    ships: AHashMap<u32, GlobalShippingChokepointShip>,
    positions: AHashMap<u32, GlobalShippingChokepointPosition>,
    epoch: u64,
    applied: u64,
    gap: bool,
    has_state: bool,
}

impl Default for VesselStore {
    fn default() -> Self {
        Self::new()
    }
}

impl VesselStore {
    pub fn new() -> Self {
        Self {
            ships: AHashMap::with_capacity(64),
            positions: AHashMap::with_capacity(64),
            epoch: 0,
            applied: 0,
            gap: false,
            has_state: false,
        }
    }

    pub fn apply(&mut self, update: &GlobalShippingChokepointUpdate) {
        if update.keyframe {
            self.ships.clear();
            self.positions.clear();
            self.epoch = update.epoch;

            if update.timestamp == 0 {
                self.applied = 0;
                self.gap = true;
                self.has_state = false;
                return;
            }

            self.ships
                .extend(update.ships.iter().map(|entry| (entry.mmsi, entry.clone())));
            self.positions
                .extend(update.positions.iter().map(|entry| (entry.mmsi, *entry)));
            self.applied = update.sequence;
            self.gap = false;
            self.has_state = true;
            return;
        }

        if update.epoch == self.epoch && update.base == self.applied {
            for ship in &update.ships {
                self.ships.insert(ship.mmsi, ship.clone());
            }
            for position in &update.positions {
                self.positions.insert(position.mmsi, *position);
            }
            for mmsi in &update.removed {
                self.ships.remove(mmsi);
                self.positions.remove(mmsi);
            }
            self.applied = update.sequence;
            self.gap = false;
            self.has_state = true;
        } else {
            self.gap = true;
            if update.epoch != self.epoch {
                self.applied = 0;
            }
        }
    }

    pub const fn has_state(&self) -> bool {
        self.has_state
    }

    pub const fn has_gap(&self) -> bool {
        self.gap
    }

    pub fn vessel_count(&self) -> usize {
        self.positions.len()
    }

    pub fn clear(&mut self) {
        self.ships.clear();
        self.positions.clear();
        self.epoch = 0;
        self.applied = 0;
        self.gap = false;
        self.has_state = false;
    }

    pub fn vessels(&self) -> Vec<Vessel> {
        let mut vessels = Vec::with_capacity(self.positions.len());
        for position in self.positions.values() {
            let ship = self.ships.get(&position.mmsi);
            vessels.push(Vessel {
                mmsi: position.mmsi,
                ship_type: ship.map_or(ShipType::Unknown, |ship| {
                    ShipType::from_code(ship.ship_type)
                }),
                position: project(
                    position.longitude as f32 / 1_000_000.0,
                    position.latitude as f32 / 1_000_000.0,
                ),
                sog: position.sog,
                cog: position.cog,
                heading: position.heading,
            });
        }
        vessels.sort_unstable_by_key(|vessel| vessel.mmsi);
        vessels
    }

    pub fn display(&self, mmsi: u32, zone: UtcOffset) -> Option<VesselDetails> {
        let position = self.positions.get(&mmsi)?;
        Some(VesselDetails::new(
            position.mmsi,
            self.ships.get(&mmsi),
            position,
            zone,
        ))
    }
}

pub fn hit_test(points: &[(u32, [f32; 2])], at: [f32; 2]) -> Option<u32> {
    let radius = HIT_RADIUS_PX * HIT_RADIUS_PX;
    points
        .iter()
        .filter_map(|(mmsi, point)| {
            let dx = point[0] - at[0];
            let dy = point[1] - at[1];
            let distance = dx * dx + dy * dy;
            (distance < radius).then_some((distance, *mmsi))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, mmsi)| mmsi)
}

#[derive(Clone, Debug)]
pub struct ChokepointWarm {
    pub account_id: SmolStr,
    pub store: VesselStore,
    pub camera: Camera,
    pub filter: ShipTypeFilter,
    pub viewport_size: [f32; 2],
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ChokepointError {
    #[error("the packaged map asset could not be loaded: {0}")]
    MapAsset(#[from] SceneError),
    #[error("the current account is not entitled to the AIS vessel feed")]
    EntitlementRequired,
    #[error("live updates have stopped due to a sequence gap")]
    SequenceGap,
    #[error("no update arrived within the staleness window")]
    StaleSilence,
    #[error("the Kytrix service connector is unavailable")]
    Unavailable,
    #[error("the Kytrix service request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the AIS stream transport failed: {0}")]
    Transport(TransportError),
}

impl From<KytrixServiceError> for ChokepointError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<TransportError> for ChokepointError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::ResyncFailed => Self::SequenceGap,
            other => Self::Transport(other),
        }
    }
}

impl ChokepointError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::MapAsset(_) => "map_asset",
            Self::EntitlementRequired => "entitlement_required",
            Self::SequenceGap => "stale_gap",
            Self::StaleSilence => "stale_silence",
            Self::Unavailable => "unavailable",
            Self::Service(service) => match service {
                KytrixServiceError::InvalidUrl(_) => "invalid_url",
                KytrixServiceError::Connect(_) => "connect",
                KytrixServiceError::Authentication(_) => "authentication",
                KytrixServiceError::Read(_) => "read",
                KytrixServiceError::Write(_) => "write",
                KytrixServiceError::Timeout => "timeout",
                KytrixServiceError::Closed => "closed",
                KytrixServiceError::Protocol(_) => "protocol",
                KytrixServiceError::Disconnected => "disconnected",
                KytrixServiceError::SlowSubscriber => "slow_subscriber",
                KytrixServiceError::AccountChanged => "account_changed",
                KytrixServiceError::RouteChanged => "route_changed",
                KytrixServiceError::Server(code) => match code {
                    ErrorCode::Unspecified => "server_unspecified",
                    ErrorCode::RateLimit => "server_rate_limit",
                    ErrorCode::EntitlementRequired => "entitlement_required",
                    ErrorCode::FinancialIndexTopicLimitExceeded => "server_index_limit",
                    ErrorCode::InvalidTopic => "server_invalid_topic",
                    ErrorCode::AuthenticationUnavailable => "server_authentication_unavailable",
                    ErrorCode::InvalidRequest => "server_invalid_request",
                    ErrorCode::NotReady => "server_not_ready",
                    ErrorCode::InvalidArgument => "server_invalid_argument",
                    ErrorCode::NotFound => "server_not_found",
                    ErrorCode::QuotaExceeded => "server_quota_exceeded",
                    ErrorCode::ProtectedAccount => "server_protected_account",
                    ErrorCode::UpstreamUnavailable => "server_upstream_unavailable",
                    ErrorCode::Timeout => "server_timeout",
                    ErrorCode::MutationUnknown => "server_mutation_unknown",
                    ErrorCode::Protocol => "server_protocol",
                },
            },
            Self::Transport(transport) => match transport {
                TransportError::ProxyConfiguration => "transport_proxy",
                TransportError::HttpClientConfiguration => "transport_http_client",
                TransportError::ClientPoolUnavailable => "transport_client_pool",
                TransportError::RequestTimedOut => "transport_timeout",
                TransportError::ResponseReadFailed => "transport_response_read",
                TransportError::ResponseBodyTooLarge { .. } => "transport_response_too_large",
                TransportError::Cancelled => "transport_cancelled",
                TransportError::Disconnected => "transport_disconnected",
                TransportError::SlowSubscriber => "transport_slow_subscriber",
                TransportError::RouteChanged => "transport_route_changed",
                TransportError::CredentialChanged => "transport_credential_changed",
                TransportError::ResyncFailed => "stale_gap",
                TransportError::Protocol { .. } => "transport_protocol",
                TransportError::SubscriptionRejected { .. } => "transport_rejected",
                TransportError::Closed => "transport_closed",
                TransportError::InvalidSubscriptionCapacity => "transport_invalid_capacity",
                TransportError::InvalidWebSocketEndpoint => "transport_invalid_endpoint",
                TransportError::WebSocketConnect { .. } => "transport_websocket_connect",
                TransportError::WebSocketIo => "transport_websocket_io",
            },
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::MapAsset(_) => lang.text("error.global_shipping_chokepoint.map_asset"),
            Self::EntitlementRequired => {
                lang.text("widget.global_shipping_chokepoint.entitlement_required")
            }
            Self::SequenceGap => lang.text("error.global_shipping_chokepoint.stale"),
            Self::StaleSilence => lang.text("error.global_shipping_chokepoint.stale_data"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::Service(error) => localize_kytrix_service_error(error, lang),
            Self::Transport(error) => localize_transport_error(error, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        let mut spec = FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        );
        if self.is_entitlement_required() {
            spec.retry_label = Some(LocalizedText::key(
                "widget.global_shipping_chokepoint.view_plans",
            ));
        }
        spec
    }
}

fn localize_kytrix_service_error(error: &KytrixServiceError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        KytrixServiceError::InvalidUrl(detail) => {
            t_smol!(translate, "error.kytrix.invalid_url", detail = detail)
        }
        KytrixServiceError::Connect(detail) => {
            t_smol!(translate, "error.kytrix.connect", detail = detail)
        }
        KytrixServiceError::Authentication(detail) => {
            t_smol!(translate, "error.kytrix.authentication", detail = detail)
        }
        KytrixServiceError::Read(detail) => {
            t_smol!(translate, "error.kytrix.read", detail = detail)
        }
        KytrixServiceError::Write(detail) => {
            t_smol!(translate, "error.kytrix.write", detail = detail)
        }
        KytrixServiceError::Timeout => lang.text("error.kytrix.timeout"),
        KytrixServiceError::Closed => lang.text("error.kytrix.closed"),
        KytrixServiceError::Protocol(detail) => {
            t_smol!(translate, "error.kytrix.protocol", detail = detail)
        }
        KytrixServiceError::Disconnected => lang.text("error.kytrix.disconnected"),
        KytrixServiceError::SlowSubscriber => lang.text("error.kytrix.slow_subscriber"),
        KytrixServiceError::AccountChanged => lang.text("error.kytrix.account_changed"),
        KytrixServiceError::RouteChanged => lang.text("error.kytrix.route_changed"),
        KytrixServiceError::Server(code) => lang.text(match code {
            ErrorCode::Unspecified => "error.kytrix.server_unspecified",
            ErrorCode::RateLimit => "error.kytrix.server_rate_limit",
            ErrorCode::EntitlementRequired => {
                "widget.global_shipping_chokepoint.entitlement_required"
            }
            ErrorCode::FinancialIndexTopicLimitExceeded => "error.kytrix.server_index_limit",
            ErrorCode::InvalidTopic => "error.kytrix.server_invalid_topic",
            ErrorCode::AuthenticationUnavailable => {
                "error.kytrix.server_authentication_unavailable"
            }
            ErrorCode::InvalidRequest => "error.kytrix.server_invalid_request",
            ErrorCode::NotReady => "error.kytrix.server_not_ready",
            ErrorCode::InvalidArgument => "error.kytrix.server_invalid_argument",
            ErrorCode::NotFound => "error.kytrix.server_not_found",
            ErrorCode::QuotaExceeded => "error.kytrix.server_quota_exceeded",
            ErrorCode::ProtectedAccount => "error.kytrix.server_protected_account",
            ErrorCode::UpstreamUnavailable => "error.kytrix.server_upstream_unavailable",
            ErrorCode::Timeout => "error.kytrix.server_timeout",
            ErrorCode::MutationUnknown => "error.kytrix.server_mutation_unknown",
            ErrorCode::Protocol => "error.kytrix.server_protocol",
        }),
    }
}

fn localize_transport_error(error: &TransportError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        TransportError::ProxyConfiguration => lang.text("error.transport.proxy"),
        TransportError::HttpClientConfiguration => lang.text("error.transport.http_client"),
        TransportError::ClientPoolUnavailable => lang.text("error.transport.client_pool"),
        TransportError::RequestTimedOut => lang.text("error.transport.timeout"),
        TransportError::ResponseReadFailed => lang.text("error.transport.response_read"),
        TransportError::ResponseBodyTooLarge { limit } => {
            t_smol!(
                translate,
                "error.transport.response_too_large",
                limit = limit
            )
        }
        TransportError::Cancelled => lang.text("error.transport.cancelled"),
        TransportError::Disconnected => lang.text("error.transport.disconnected"),
        TransportError::SlowSubscriber => lang.text("error.transport.slow_subscriber"),
        TransportError::RouteChanged => lang.text("error.transport.route_changed"),
        TransportError::CredentialChanged => lang.text("error.transport.credential_changed"),
        TransportError::ResyncFailed => lang.text("error.global_shipping_chokepoint.stale"),
        TransportError::Protocol { operation } => {
            t_smol!(translate, "error.transport.protocol", operation = operation)
        }
        TransportError::SubscriptionRejected { code, message } => t_smol!(
            translate,
            "error.transport.rejected",
            code = code,
            message = message
        ),
        TransportError::Closed => lang.text("error.transport.closed"),
        TransportError::InvalidSubscriptionCapacity => {
            lang.text("error.transport.invalid_capacity")
        }
        TransportError::InvalidWebSocketEndpoint => {
            lang.text("error.transport.invalid_websocket_endpoint")
        }
        TransportError::WebSocketConnect { failure } => {
            let cause = match failure {
                UpgradeFailure::Timeout => lang.text("error.upgrade.timeout"),
                UpgradeFailure::Transport { detail } => {
                    t_smol!(translate, "error.upgrade.transport", detail = detail)
                }
                UpgradeFailure::Rejected { status } => {
                    t_smol!(translate, "error.upgrade.rejected", status = status)
                }
                UpgradeFailure::Handshake { detail } => {
                    t_smol!(translate, "error.upgrade.handshake", detail = detail)
                }
            };
            t_smol!(
                translate,
                "error.transport.websocket_connect",
                cause = cause
            )
        }
        TransportError::WebSocketIo => lang.text("error.transport.websocket_io"),
    }
}

pub fn sign_in_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.global_shipping_chokepoint.sign_in");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .or_else(|| trimmed.strip_prefix("<p>"))
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}
