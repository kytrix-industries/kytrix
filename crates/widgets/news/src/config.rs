use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NewsConfig {
    #[serde(rename = "sound", default = "default_sound_enabled")]
    pub sound: bool,
}

const fn default_sound_enabled() -> bool {
    true
}

impl Default for NewsConfig {
    fn default() -> Self {
        Self { sound: true }
    }
}

impl WidgetConfig for NewsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
