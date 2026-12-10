use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct EthereumWalletConfig;

impl WidgetConfig for EthereumWalletConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
