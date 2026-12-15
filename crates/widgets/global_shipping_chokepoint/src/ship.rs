use std::sync::OnceLock;

use ui::{color::Color, theme::Theme};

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

fn build_palette(theme: &Theme) -> [Color; SHIP_TYPE_COUNT] {
    let p = theme.palette;
    [
        p.chart_series[0],
        p.follow_groups[0].foreground,
        p.follow_groups[4].foreground,
        p.follow_groups[1].foreground,
        p.danger,
        p.follow_groups[2].foreground,
        p.severity_scale[2],
        p.chart_series[3],
        p.follow_groups[3].foreground,
        p.sentiment_scale[3],
        p.chart_series[2],
        p.follow_groups[5].foreground,
        p.follow_groups[6].foreground,
        p.success,
        p.info,
        p.follow_groups[7].foreground,
        p.chart_series[4],
        p.follow_groups[0]
            .foreground
            .lerp(p.follow_groups[1].foreground, 0.5),
        p.chart_series[5],
        p.text_primary,
    ]
}

static DARK_PALETTE: OnceLock<[Color; SHIP_TYPE_COUNT]> = OnceLock::new();

pub fn ship_colors() -> &'static [Color; SHIP_TYPE_COUNT] {
    DARK_PALETTE.get_or_init(|| {
        let theme = Theme::dark();
        build_palette(&theme)
    })
}
