use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{FinancialIndexDataError, SelectedFinancialIndex, normalize_selection};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum FinancialIndexDisplayMode {
    #[default]
    #[serde(rename = "Grid")]
    Grid,
    #[serde(rename = "Table")]
    Table,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct FinancialIndexConfig {
    #[serde(rename = "selection")]
    selection: Vec<SelectedFinancialIndex>,
    #[serde(rename = "mode")]
    mode: FinancialIndexDisplayMode,
}

impl FinancialIndexConfig {
    pub fn new(
        selection: Vec<SelectedFinancialIndex>,
        mode: FinancialIndexDisplayMode,
    ) -> Result<Self, FinancialIndexDataError> {
        let normalized = normalize_selection(&selection)?;
        Ok(Self {
            selection: normalized,
            mode,
        })
    }

    pub fn selection(&self) -> &[SelectedFinancialIndex] {
        &self.selection
    }

    pub const fn mode(&self) -> FinancialIndexDisplayMode {
        self.mode
    }

    pub(crate) fn set_selection(&mut self, selection: Vec<SelectedFinancialIndex>) {
        self.selection = selection;
    }

    pub(crate) fn set_mode(&mut self, mode: FinancialIndexDisplayMode) {
        self.mode = mode;
    }
}

impl WidgetConfig for FinancialIndexConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl<'de> Deserialize<'de> for FinancialIndexConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "selection")]
            selection: Vec<SelectedFinancialIndex>,
            #[serde(rename = "mode")]
            mode: FinancialIndexDisplayMode,
        }

        let wire = Wire::deserialize(deserializer)?;
        let selection = normalize_selection(&wire.selection).map_err(serde::de::Error::custom)?;
        Ok(Self {
            selection,
            mode: wire.mode,
        })
    }
}
