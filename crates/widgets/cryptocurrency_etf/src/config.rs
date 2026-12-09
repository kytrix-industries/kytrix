use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use serde::{Deserialize, Serialize};

use crate::model::{EtfAsset, EtfDataset, EtfFundSelection, EtfWindow};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CryptocurrencyEtfConfig {
    #[serde(default, rename = "asset")]
    pub asset: EtfAsset,
    #[serde(default, rename = "fund")]
    pub fund: EtfFundSelection,
    #[serde(default, rename = "window")]
    pub window: EtfWindow,
}

impl CryptocurrencyEtfConfig {
    pub fn sanitize_for_dataset(&mut self, dataset: &EtfDataset) -> bool {
        if let EtfFundSelection::Named(name) = &self.fund
            && dataset.fund_index(name.as_str()).is_none()
        {
            self.fund = EtfFundSelection::All;
            return true;
        }
        false
    }
}

impl WidgetConfig for CryptocurrencyEtfConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
