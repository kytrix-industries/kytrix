use ui::{color::Color, theme::Theme};

use crate::ship::{SHIP_TYPE_COUNT, ship_colors};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapPalette {
    pub ocean: Color,
    pub land: Color,
    pub border: Color,
    pub road: Color,
    pub road_minor: Color,
    pub hover_ring: Color,
    pub country_label: Color,
    pub city_label: Color,
    pub water_label: Color,
    pub ships: &'static [Color; SHIP_TYPE_COUNT],
}

impl MapPalette {
    pub fn resolve(theme: &Theme) -> Self {
        let mp = theme.palette.map_palette;
        Self {
            ocean: mp.ocean,
            land: mp.land,
            border: mp.border,
            road: mp.road,
            road_minor: mp.road_minor,
            hover_ring: mp.vessel_highlight_base,
            country_label: mp.country_label,
            city_label: mp.city_label,
            water_label: mp.water_label,
            ships: ship_colors(),
        }
    }
}
