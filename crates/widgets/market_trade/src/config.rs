use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketTradeTabConfig;

impl WidgetConfig for MarketTradeTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
