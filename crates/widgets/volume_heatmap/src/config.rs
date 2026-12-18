use market_model::venue::VenueId;
use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeHeatmapConfig {
    #[serde(default)]
    pub venues: Vec<VenueId>,
}

impl VolumeHeatmapConfig {
    pub fn normalize(&mut self) {
        self.venues.sort_unstable();
        self.venues.dedup();
    }
}

impl WidgetConfig for VolumeHeatmapConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
