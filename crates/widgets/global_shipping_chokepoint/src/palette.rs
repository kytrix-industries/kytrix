use ui_core::color::Color;
use ui_kit::theme::{Appearance, Theme};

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
        let appearance = theme.config.appearance;
        match appearance {
            Appearance::Dark => Self {
                ocean: Color::hex(0x0B1320),
                land: Color::hex(0x1D2430),
                border: Color::hex(0x4E607A),
                road: Color::hex(0x323D4E),
                road_minor: Color::hex(0x283242),
                hover_ring: theme.palette.info,
                country_label: Color::srgb(0.88, 0.91, 0.96, 0.78),
                city_label: Color::srgb(0.74, 0.79, 0.86, 0.86),
                water_label: Color::srgb(0.49, 0.63, 0.80, 0.72),
                ships: ship_colors(appearance),
            },
            Appearance::Light => Self {
                ocean: Color::hex(0xC5D8EC),
                land: Color::hex(0xEDF0F5),
                border: Color::hex(0x6D7D94),
                road: Color::hex(0xCBD3DF),
                road_minor: Color::hex(0xD8DFE9),
                hover_ring: theme.palette.info,
                country_label: Color::srgb(0.16, 0.20, 0.28, 0.80),
                city_label: Color::srgb(0.24, 0.29, 0.37, 0.88),
                water_label: Color::srgb(0.18, 0.36, 0.56, 0.76),
                ships: ship_colors(appearance),
            },
        }
    }
}
