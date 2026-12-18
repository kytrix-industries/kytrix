use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct XFeedConfig;

impl WidgetConfig for XFeedConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
