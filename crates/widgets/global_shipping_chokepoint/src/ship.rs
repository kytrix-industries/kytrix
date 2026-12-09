use std::sync::OnceLock;

use ui_core::color::Color;
use ui_kit::theme::Appearance;

pub const SHIP_TYPES: [ShipType; 20] = [
    ShipType::Tanker,
    ShipType::Cargo,
    ShipType::Passenger,
    ShipType::Fishing,
    ShipType::Towing,
    ShipType::Dredging,
    ShipType::Military,
    ShipType::Sailing,
    ShipType::Pleasure,
    ShipType::HighSpeed,
    ShipType::Pilot,
    ShipType::SearchAndRescue,
    ShipType::PortTender,
    ShipType::AntiPollution,
    ShipType::LawEnforcement,
    ShipType::Medical,
    ShipType::Noncombatant,
    ShipType::WingInGround,
    ShipType::Other,
    ShipType::Unknown,
];

pub const SHIP_TYPE_COUNT: usize = SHIP_TYPES.len();

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ShipType {
    Tanker,
    Cargo,
    Passenger,
    Fishing,
    Towing,
    Dredging,
    Military,
    Sailing,
    Pleasure,
    HighSpeed,
    Pilot,
    SearchAndRescue,
    PortTender,
    AntiPollution,
    LawEnforcement,
    Medical,
    Noncombatant,
    WingInGround,
    Other,
    Unknown,
}

impl ShipType {
    pub const fn from_code(code: u32) -> Self {
        match code {
            0 => Self::Unknown,
            20..=29 => Self::WingInGround,
            30 => Self::Fishing,
            31 | 32 | 52 => Self::Towing,
            33 | 34 => Self::Dredging,
            35 => Self::Military,
            36 => Self::Sailing,
            37 => Self::Pleasure,
            40..=49 => Self::HighSpeed,
            50 => Self::Pilot,
            51 => Self::SearchAndRescue,
            53 => Self::PortTender,
            54 => Self::AntiPollution,
            55 => Self::LawEnforcement,
            58 => Self::Medical,
            59 => Self::Noncombatant,
            60..=69 => Self::Passenger,
            70..=79 => Self::Cargo,
            80..=89 => Self::Tanker,
            _ => Self::Other,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Tanker => 0,
            Self::Cargo => 1,
            Self::Passenger => 2,
            Self::Fishing => 3,
            Self::Towing => 4,
            Self::Dredging => 5,
            Self::Military => 6,
            Self::Sailing => 7,
            Self::Pleasure => 8,
            Self::HighSpeed => 9,
            Self::Pilot => 10,
            Self::SearchAndRescue => 11,
            Self::PortTender => 12,
            Self::AntiPollution => 13,
            Self::LawEnforcement => 14,
            Self::Medical => 15,
            Self::Noncombatant => 16,
            Self::WingInGround => 17,
            Self::Other => 18,
            Self::Unknown => 19,
        }
    }

    pub const fn key(self) -> &'static str {
        KEYS[self.index()]
    }

    pub const fn label_key(self) -> &'static str {
        LABEL_KEYS[self.index()]
    }

    pub fn from_key(key: &str) -> Option<Self> {
        SHIP_TYPES
            .iter()
            .copied()
            .find(|ship_type| ship_type.key() == key)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ShipTypeFilter {
    #[default]
    All,
    Only(ShipType),
}

impl ShipTypeFilter {
    pub const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Only(ship_type) => ship_type.key(),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        if key == Self::All.key() {
            return Some(Self::All);
        }
        ShipType::from_key(key).map(Self::Only)
    }

    pub const fn matches(self, ship_type: ShipType) -> bool {
        match self {
            Self::All => true,
            Self::Only(selected) => selected.index() == ship_type.index(),
        }
    }

    pub const fn option_index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Only(ship_type) => ship_type.index() + 1,
        }
    }

    pub fn from_option_index(index: usize) -> Option<Self> {
        if index == 0 {
            Some(Self::All)
        } else {
            SHIP_TYPES.get(index - 1).copied().map(Self::Only)
        }
    }
}

const KEYS: [&str; SHIP_TYPE_COUNT] = [
    "tanker",
    "cargo",
    "passenger",
    "fishing",
    "towing",
    "dredging",
    "military",
    "sailing",
    "pleasure",
    "high_speed",
    "pilot",
    "search_and_rescue",
    "port_tender",
    "anti_pollution",
    "law_enforcement",
    "medical",
    "noncombatant",
    "wing_in_ground",
    "other",
    "unknown",
];

const LABEL_KEYS: [&str; SHIP_TYPE_COUNT] = [
    "widget.global_shipping_chokepoint.ship_type.tanker",
    "widget.global_shipping_chokepoint.ship_type.cargo",
    "widget.global_shipping_chokepoint.ship_type.passenger",
    "widget.global_shipping_chokepoint.ship_type.fishing",
    "widget.global_shipping_chokepoint.ship_type.towing",
    "widget.global_shipping_chokepoint.ship_type.dredging",
    "widget.global_shipping_chokepoint.ship_type.military",
    "widget.global_shipping_chokepoint.ship_type.sailing",
    "widget.global_shipping_chokepoint.ship_type.pleasure",
    "widget.global_shipping_chokepoint.ship_type.high_speed",
    "widget.global_shipping_chokepoint.ship_type.pilot",
    "widget.global_shipping_chokepoint.ship_type.search_and_rescue",
    "widget.global_shipping_chokepoint.ship_type.port_tender",
    "widget.global_shipping_chokepoint.ship_type.anti_pollution",
    "widget.global_shipping_chokepoint.ship_type.law_enforcement",
    "widget.global_shipping_chokepoint.ship_type.medical",
    "widget.global_shipping_chokepoint.ship_type.noncombatant",
    "widget.global_shipping_chokepoint.ship_type.wing_in_ground",
    "widget.global_shipping_chokepoint.ship_type.other",
    "widget.global_shipping_chokepoint.ship_type.unknown",
];

fn hsl_to_color(hue_degrees: f32, saturation: f32, lightness: f32) -> Color {
    let hue = hue_degrees.rem_euclid(360.0) / 60.0;
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let second = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (red, green, blue) = match hue as u32 {
        0 => (chroma, second, 0.0),
        1 => (second, chroma, 0.0),
        2 => (0.0, chroma, second),
        3 => (0.0, second, chroma),
        4 => (second, 0.0, chroma),
        _ => (chroma, 0.0, second),
    };
    let base = lightness - chroma / 2.0;
    Color::srgb(red + base, green + base, blue + base, 1.0)
}

fn build_palette(hsl: &[(f32, f32, f32); SHIP_TYPE_COUNT]) -> [Color; SHIP_TYPE_COUNT] {
    hsl.map(|(hue, saturation, lightness)| hsl_to_color(hue, saturation, lightness))
}

const LIGHT_HSL: [(f32, f32, f32); SHIP_TYPE_COUNT] = [
    (30.0, 0.84, 0.40),
    (215.0, 0.72, 0.40),
    (275.0, 0.64, 0.42),
    (140.0, 0.70, 0.35),
    (0.0, 0.74, 0.40),
    (50.0, 0.80, 0.32),
    (350.0, 0.58, 0.32),
    (190.0, 0.70, 0.38),
    (320.0, 0.72, 0.40),
    (85.0, 0.78, 0.34),
    (240.0, 0.65, 0.42),
    (15.0, 0.80, 0.40),
    (170.0, 0.56, 0.36),
    (100.0, 0.60, 0.38),
    (225.0, 0.62, 0.32),
    (335.0, 0.56, 0.44),
    (260.0, 0.36, 0.40),
    (120.0, 0.50, 0.42),
    (30.0, 0.20, 0.36),
    (0.0, 0.00, 0.44),
];

const DARK_HSL: [(f32, f32, f32); SHIP_TYPE_COUNT] = [
    (30.0, 0.82, 0.74),
    (215.0, 0.70, 0.70),
    (275.0, 0.62, 0.78),
    (145.0, 0.68, 0.64),
    (0.0, 0.72, 0.72),
    (50.0, 0.78, 0.76),
    (350.0, 0.56, 0.62),
    (190.0, 0.68, 0.68),
    (320.0, 0.70, 0.76),
    (85.0, 0.76, 0.70),
    (240.0, 0.64, 0.78),
    (15.0, 0.78, 0.74),
    (170.0, 0.56, 0.66),
    (100.0, 0.58, 0.68),
    (225.0, 0.60, 0.62),
    (335.0, 0.54, 0.80),
    (260.0, 0.35, 0.74),
    (120.0, 0.48, 0.74),
    (30.0, 0.18, 0.66),
    (0.0, 0.00, 0.82),
];

static LIGHT_PALETTE: OnceLock<[Color; SHIP_TYPE_COUNT]> = OnceLock::new();
static DARK_PALETTE: OnceLock<[Color; SHIP_TYPE_COUNT]> = OnceLock::new();

pub fn ship_colors(appearance: Appearance) -> &'static [Color; SHIP_TYPE_COUNT] {
    match appearance {
        Appearance::Light => LIGHT_PALETTE.get_or_init(|| build_palette(&LIGHT_HSL)),
        Appearance::Dark => DARK_PALETTE.get_or_init(|| build_palette(&DARK_HSL)),
    }
}
