use app_config::widget::WidgetConfigSchemaVersion;
use market_participants_model::{
    identifier::VenueId, instrument::InstrumentKind, routing::CapabilityId,
};
use ui_core::math::{LogicalSize, px};
use ui_kit::kit::IconName;

use crate::identity::WidgetId;

pub const DEFAULT_PANE_MIN_WIDTH: f32 = 200.0;
pub const DEFAULT_PANE_MIN_HEIGHT: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidgetCategory {
    Market,
    Derivatives,
    Macro,
    Wallets,
    Intelligence,
}

impl WidgetCategory {
    pub const ALL: [Self; 5] = [
        Self::Market,
        Self::Derivatives,
        Self::Macro,
        Self::Wallets,
        Self::Intelligence,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Market => "widget.category.market",
            Self::Derivatives => "widget.category.derivatives",
            Self::Macro => "widget.category.macro_flows",
            Self::Wallets => "widget.category.wallets",
            Self::Intelligence => "widget.category.intelligence",
        }
    }

    pub const fn description_key(self) -> &'static str {
        match self {
            Self::Market => "widget.category_desc.market",
            Self::Derivatives => "widget.category_desc.derivatives",
            Self::Macro => "widget.category_desc.macro_flows",
            Self::Wallets => "widget.category_desc.wallets",
            Self::Intelligence => "widget.category_desc.intelligence",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InstrumentKindFilter {
    #[default]
    All,
    SpotOnly,
    PerpetualOnly,
    DerivativesOnly,
    Kind(InstrumentKind),
}

impl InstrumentKindFilter {
    pub const fn matches(self, kind: InstrumentKind) -> bool {
        match self {
            Self::All => true,
            Self::SpotOnly => matches!(kind, InstrumentKind::Spot),
            Self::PerpetualOnly => matches!(kind, InstrumentKind::Perpetual),
            Self::DerivativesOnly => kind.is_derivative(),
            Self::Kind(expected) => {
                matches!(
                    (expected, kind),
                    (InstrumentKind::Spot, InstrumentKind::Spot)
                        | (InstrumentKind::Perpetual, InstrumentKind::Perpetual)
                        | (InstrumentKind::Future, InstrumentKind::Future)
                        | (InstrumentKind::Option, InstrumentKind::Option)
                        | (InstrumentKind::Outcome, InstrumentKind::Outcome)
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InstrumentCapabilitySpec {
    pub required_capability: CapabilityId,
    pub kind_filter: InstrumentKindFilter,
    pub venue_only: Option<VenueId>,
}

impl InstrumentCapabilitySpec {
    pub const fn new(required_capability: CapabilityId) -> Self {
        Self {
            required_capability,
            kind_filter: InstrumentKindFilter::All,
            venue_only: None,
        }
    }

    pub const fn with_kind_filter(mut self, kind_filter: InstrumentKindFilter) -> Self {
        self.kind_filter = kind_filter;
        self
    }

    pub const fn with_venue(mut self, venue: VenueId) -> Self {
        self.venue_only = Some(venue);
        self
    }

    pub const fn accepts_venue(self, venue: VenueId) -> bool {
        match self.venue_only {
            Some(expected) => expected as u8 == venue as u8,
            None => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InstrumentRole {
    #[default]
    None,
    TabbedFollow(InstrumentCapabilitySpec),
    PublishAndHighlight(InstrumentCapabilitySpec),
}

impl InstrumentRole {
    pub const fn supports_follow(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const fn supports_tabs(self) -> bool {
        matches!(self, Self::TabbedFollow(_))
    }

    pub const fn capability_spec(self) -> Option<InstrumentCapabilitySpec> {
        match self {
            Self::None => None,
            Self::TabbedFollow(spec) | Self::PublishAndHighlight(spec) => Some(spec),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WidgetDescriptor {
    pub id: WidgetId,
    pub display_name_key: &'static str,
    pub description_key: Option<&'static str>,
    pub category: WidgetCategory,
    pub icon: IconName,
    pub config_schema_version: WidgetConfigSchemaVersion,
    pub instrument_role: InstrumentRole,
    pub min_size: LogicalSize,
}

impl WidgetDescriptor {
    pub const fn new(
        id: WidgetId,
        display_name_key: &'static str,
        category: WidgetCategory,
        icon: IconName,
        config_schema_version: WidgetConfigSchemaVersion,
    ) -> Self {
        Self {
            id,
            display_name_key,
            description_key: None,
            category,
            icon,
            config_schema_version,
            instrument_role: InstrumentRole::None,
            min_size: LogicalSize::new(px(DEFAULT_PANE_MIN_WIDTH), px(DEFAULT_PANE_MIN_HEIGHT)),
        }
    }

    pub const fn with_description(mut self, description_key: &'static str) -> Self {
        self.description_key = Some(description_key);
        self
    }

    pub const fn with_instrument_role(mut self, role: InstrumentRole) -> Self {
        self.instrument_role = role;
        self
    }

    pub const fn with_min_size(mut self, width: f32, height: f32) -> Self {
        self.min_size = LogicalSize::new(px(width), px(height));
        self
    }
}
