use serde::{Deserialize, Deserializer, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::model::{MarketIndicesDataError, SelectedMarketIndex, normalize_selection};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MarketIndicesDisplayMode {
    #[default]
    #[serde(rename = "Grid")]
    Grid,
    #[serde(rename = "Table")]
    Table,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct MarketIndicesConfig {
    #[serde(rename = "selection")]
    selection: Vec<SelectedMarketIndex>,
    #[serde(rename = "mode")]
    mode: MarketIndicesDisplayMode,
}

impl MarketIndicesConfig {
    pub fn new(
        selection: Vec<SelectedMarketIndex>,
        mode: MarketIndicesDisplayMode,
    ) -> Result<Self, MarketIndicesDataError> {
        let normalized = normalize_selection(&selection)?;
        Ok(Self {
            selection: normalized,
            mode,
        })
    }

    pub fn selection(&self) -> &[SelectedMarketIndex] {
        &self.selection
    }

    pub const fn mode(&self) -> MarketIndicesDisplayMode {
        self.mode
    }

    pub(crate) fn set_selection(&mut self, selection: Vec<SelectedMarketIndex>) {
        self.selection = selection;
    }

    pub(crate) fn set_mode(&mut self, mode: MarketIndicesDisplayMode) {
        self.mode = mode;
    }
}

impl WidgetConfig for MarketIndicesConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl<'de> Deserialize<'de> for MarketIndicesConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "selection")]
            selection: Vec<SelectedMarketIndex>,
            #[serde(rename = "mode")]
            mode: MarketIndicesDisplayMode,
        }

        let wire = Wire::deserialize(deserializer)?;
        let selection = normalize_selection(&wire.selection).map_err(serde::de::Error::custom)?;
        Ok(Self {
            selection,
            mode: wire.mode,
        })
    }
}
