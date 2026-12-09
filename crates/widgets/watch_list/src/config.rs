use ahash::AHashSet;
use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_model::listing::route::VenueListingKey;
use serde::{Deserialize, Deserializer, Serialize, de};

pub const MAX_WATCH_LIST_ENTRIES: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchListConfig {
    #[serde(default, rename = "entries", deserialize_with = "deserialize_entries")]
    pub entries: Vec<VenueListingKey>,
}

impl WidgetConfig for WatchListConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

fn deserialize_entries<'de, D>(deserializer: D) -> Result<Vec<VenueListingKey>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Vec::<VenueListingKey>::deserialize(deserializer)?;
    if entries.len() > MAX_WATCH_LIST_ENTRIES {
        return Err(de::Error::custom(format!(
            "watch list supports at most {MAX_WATCH_LIST_ENTRIES} entries, got {}",
            entries.len()
        )));
    }
    let mut seen: AHashSet<&VenueListingKey> = AHashSet::with_capacity(entries.len());
    for entry in &entries {
        if !seen.insert(entry) {
            return Err(de::Error::custom("watch list contains duplicate entries"));
        }
    }
    Ok(entries)
}
