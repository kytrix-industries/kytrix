use ahash::AHashSet;
use market_model::ListingKey;
use serde::{Deserialize, Deserializer, Serialize, de};
use smol_str::SmolStr;
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

pub const MAX_WATCH_LIST_ENTRIES: usize = 100;
pub const MAX_WATCH_LISTS: usize = 12;
pub const DEFAULT_LIST_ID: &str = "default";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchListSortColumn {
    Instrument,
    Price,
    Change,
    ChangePercent,
    Volume,
    Notional,
}

impl WatchListSortColumn {
    pub const fn is_dynamic(self) -> bool {
        !matches!(self, Self::Instrument)
    }

    pub const fn initial_direction(self) -> SortDirection {
        match self {
            Self::Instrument => SortDirection::Asc,
            Self::Price | Self::Change | Self::ChangePercent | Self::Volume | Self::Notional => {
                SortDirection::Desc
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WatchListSort {
    pub column: WatchListSortColumn,
    pub direction: SortDirection,
}

impl WatchListSort {
    pub const fn new(column: WatchListSortColumn, direction: SortDirection) -> Self {
        Self { column, direction }
    }

    pub fn cycle(current: Option<Self>, column: WatchListSortColumn) -> Option<Self> {
        let initial = column.initial_direction();
        let second = match initial {
            SortDirection::Asc => SortDirection::Desc,
            SortDirection::Desc => SortDirection::Asc,
        };
        match current {
            Some(cur) if cur.column == column && cur.direction == initial => {
                Some(Self::new(column, second))
            }
            Some(cur) if cur.column == column => None,
            _ => Some(Self::new(column, initial)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchListGroupConfig {
    pub id: SmolStr,
    #[serde(default)]
    pub name: SmolStr,
    #[serde(default)]
    pub entries: Vec<ListingKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<ListingKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<WatchListSort>,
}

impl WatchListGroupConfig {
    pub fn default_empty() -> Self {
        Self {
            id: SmolStr::new_static(DEFAULT_LIST_ID),
            name: SmolStr::new_static(""),
            entries: Vec::new(),
            pinned: Vec::new(),
            sort: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WatchListConfig {
    pub lists: Vec<WatchListGroupConfig>,
    pub active_list_id: SmolStr,
}

impl Default for WatchListConfig {
    fn default() -> Self {
        Self {
            lists: vec![WatchListGroupConfig::default_empty()],
            active_list_id: SmolStr::new_static(DEFAULT_LIST_ID),
        }
    }
}

impl WatchListConfig {
    pub fn from_entries(entries: Vec<ListingKey>) -> Self {
        Self {
            lists: vec![WatchListGroupConfig {
                id: SmolStr::new_static(DEFAULT_LIST_ID),
                name: SmolStr::new_static(""),
                entries,
                pinned: Vec::new(),
                sort: None,
            }],
            active_list_id: SmolStr::new_static(DEFAULT_LIST_ID),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.lists.is_empty() {
            return Err("watch list requires at least 1 sub-list".to_owned());
        }
        if self.lists.len() > MAX_WATCH_LISTS {
            return Err(format!(
                "watch list supports at most {MAX_WATCH_LISTS} sub-lists, got {}",
                self.lists.len()
            ));
        }

        let mut list_ids: AHashSet<&str> = AHashSet::with_capacity(self.lists.len());
        let mut global_unique: AHashSet<&ListingKey> =
            AHashSet::with_capacity(MAX_WATCH_LIST_ENTRIES);

        for list in &self.lists {
            if list.id.trim().is_empty() {
                return Err("watch list sub-list id cannot be empty".to_owned());
            }
            if !list_ids.insert(list.id.as_str()) {
                return Err(format!("duplicate watch list sub-list id: {}", list.id));
            }
            let mut local_seen: AHashSet<&ListingKey> = AHashSet::with_capacity(list.entries.len());
            for entry in &list.entries {
                if !local_seen.insert(entry) {
                    return Err(format!(
                        "watch list sub-list '{}' contains duplicate entry",
                        list.id
                    ));
                }
                global_unique.insert(entry);
            }
            let mut pinned_seen: AHashSet<&ListingKey> = AHashSet::with_capacity(list.pinned.len());
            for pin in &list.pinned {
                if !pinned_seen.insert(pin) {
                    return Err(format!(
                        "watch list sub-list '{}' contains duplicate pinned entry",
                        list.id
                    ));
                }
                if !local_seen.contains(pin) {
                    return Err(format!(
                        "watch list sub-list '{}' pins an entry not in its entries",
                        list.id
                    ));
                }
            }
        }

        if global_unique.len() > MAX_WATCH_LIST_ENTRIES {
            return Err(format!(
                "watch list supports at most {MAX_WATCH_LIST_ENTRIES} unique entries across all sub-lists, got {}",
                global_unique.len()
            ));
        }

        if !self.active_list_id.is_empty() && !list_ids.contains(self.active_list_id.as_str()) {
            return Err(format!(
                "active_list_id '{}' does not match any sub-list",
                self.active_list_id
            ));
        }

        Ok(())
    }
}

impl WidgetConfig for WatchListConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWatchListConfig {
    #[serde(default)]
    lists: Option<Vec<WatchListGroupConfig>>,
    #[serde(default)]
    active_list_id: Option<SmolStr>,
}

impl<'de> Deserialize<'de> for WatchListConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawWatchListConfig::deserialize(deserializer)?;
        let lists = match raw.lists {
            Some(lists) => lists,
            None => vec![WatchListGroupConfig::default_empty()],
        };
        let active_list_id = match raw.active_list_id {
            Some(id) if !id.is_empty() => id,
            _ => lists
                .first()
                .map(|l| l.id.clone())
                .unwrap_or_else(|| SmolStr::new_static(DEFAULT_LIST_ID)),
        };
        let cfg = Self {
            lists,
            active_list_id,
        };
        cfg.validate().map_err(de::Error::custom)?;
        Ok(cfg)
    }
}
