use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct EthereumWalletConfig;

impl WidgetConfig for EthereumWalletConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
