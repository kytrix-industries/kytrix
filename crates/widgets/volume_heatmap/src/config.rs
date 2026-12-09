use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_model::identifier::VenueId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeHeatmapConfig {
    #[serde(rename = "venue", default)]
    pub venue: Option<VenueId>,
}

impl WidgetConfig for VolumeHeatmapConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
