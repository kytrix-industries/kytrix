use market_model::VenueId;
use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeHeatmapConfig {
    #[serde(rename = "venue", default)]
    pub venue: Option<VenueId>,
}

impl WidgetConfig for VolumeHeatmapConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
