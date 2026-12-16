use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct FearAndGreedConfig;

impl WidgetConfig for FearAndGreedConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
