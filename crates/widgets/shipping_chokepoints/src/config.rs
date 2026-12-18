use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::ship::ShipTypeFilter;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ShippingChokepointsConfig {
    #[serde(default, rename = "ship_type_filter")]
    pub ship_type_filter: Option<SmolStr>,
}

impl ShippingChokepointsConfig {
    pub fn from_filter(filter: ShipTypeFilter) -> Self {
        Self {
            ship_type_filter: match filter {
                ShipTypeFilter::All => None,
                ShipTypeFilter::Only(ship_type) => Some(SmolStr::new_static(ship_type.key())),
            },
        }
    }

    pub fn validated_filter(&self) -> ShipTypeFilter {
        self.ship_type_filter
            .as_deref()
            .and_then(ShipTypeFilter::from_key)
            .unwrap_or(ShipTypeFilter::All)
    }
}

impl WidgetConfig for ShippingChokepointsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
