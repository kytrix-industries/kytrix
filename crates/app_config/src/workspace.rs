use std::{fmt, num::NonZeroU8};

use ahash::AHashSet;
use market_participants_model::market::selection::InstrumentSelection;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use smol_str::SmolStr;
use thiserror::Error;
use uuid::Uuid;

use crate::widget::VersionedWidgetConfig;

pub const WORKSPACES_SCHEMA_VERSION: u32 = 1;
pub const MIN_SPLIT_RATIO: f32 = 0.05;
pub const MAX_SPLIT_RATIO: f32 = 0.95;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct WorkspaceId(SmolStr);

impl WorkspaceId {
    pub fn generate() -> Self {
        Self(SmolStr::new(Uuid::new_v4().to_string()))
    }

    pub fn new(value: impl Into<SmolStr>) -> Result<Self, InvalidIdentifierError> {
        let raw = value.into();
        if raw.trim().is_empty() {
            return Err(InvalidIdentifierError::Empty);
        }
        Ok(Self(raw))
    }

    pub const fn new_static(value: &'static str) -> Self {
        assert!(!value.is_empty());
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for WorkspaceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::new(raw).map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct PaneId(SmolStr);

impl PaneId {
    pub fn generate() -> Self {
        Self(SmolStr::new(Uuid::new_v4().to_string()))
    }

    pub fn new(value: impl Into<SmolStr>) -> Result<Self, InvalidIdentifierError> {
        let raw = value.into();
        if raw.trim().is_empty() {
            return Err(InvalidIdentifierError::Empty);
        }
        Ok(Self(raw))
    }

    pub const fn new_static(value: &'static str) -> Self {
        assert!(!value.is_empty());
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for PaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for PaneId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::new(raw).map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct TabId(SmolStr);

impl TabId {
    pub fn generate() -> Self {
        Self(SmolStr::new(Uuid::new_v4().to_string()))
    }

    pub fn new(value: impl Into<SmolStr>) -> Result<Self, InvalidIdentifierError> {
        let raw = value.into();
        if raw.trim().is_empty() {
            return Err(InvalidIdentifierError::Empty);
        }
        Ok(Self(raw))
    }

    pub const fn new_static(value: &'static str) -> Self {
        assert!(!value.is_empty());
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for TabId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::new(raw).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum InvalidIdentifierError {
    #[error("identifier must not be empty")]
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FollowGroup(NonZeroU8);

impl FollowGroup {
    pub const GROUP_1: Self = Self(NonZeroU8::new(1).expect("1 is non-zero"));
    pub const GROUP_2: Self = Self(NonZeroU8::new(2).expect("2 is non-zero"));
    pub const GROUP_3: Self = Self(NonZeroU8::new(3).expect("3 is non-zero"));
    pub const GROUP_4: Self = Self(NonZeroU8::new(4).expect("4 is non-zero"));
    pub const GROUP_5: Self = Self(NonZeroU8::new(5).expect("5 is non-zero"));
    pub const GROUP_6: Self = Self(NonZeroU8::new(6).expect("6 is non-zero"));
    pub const GROUP_7: Self = Self(NonZeroU8::new(7).expect("7 is non-zero"));
    pub const GROUP_8: Self = Self(NonZeroU8::new(8).expect("8 is non-zero"));
    pub const GROUP_9: Self = Self(NonZeroU8::new(9).expect("9 is non-zero"));

    pub const ALL: [Self; 9] = [
        Self::GROUP_1,
        Self::GROUP_2,
        Self::GROUP_3,
        Self::GROUP_4,
        Self::GROUP_5,
        Self::GROUP_6,
        Self::GROUP_7,
        Self::GROUP_8,
        Self::GROUP_9,
    ];

    pub const fn new(number: u8) -> Result<Self, InvalidFollowGroupError> {
        if number < 1 || number > 9 {
            return Err(InvalidFollowGroupError(number));
        }
        match NonZeroU8::new(number) {
            Some(nz) => Ok(Self(nz)),
            None => Err(InvalidFollowGroupError(number)),
        }
    }

    pub const fn number(self) -> u8 {
        self.0.get()
    }

    pub const fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

impl fmt::Display for FollowGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.get())
    }
}

impl Serialize for FollowGroup {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u8(self.0.get())
    }
}

impl<'de> Deserialize<'de> for FollowGroup {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = u8::deserialize(deserializer)?;
        Self::new(value).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("follow group must be between 1 and 9; found {0}")]
pub struct InvalidFollowGroupError(pub u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitOrientation {
    #[serde(rename = "horizontal")]
    Horizontal,
    #[serde(rename = "vertical")]
    Vertical,
}

#[derive(Clone, Copy, Debug)]
pub struct SplitRatio(f32);

impl SplitRatio {
    pub const HALF: Self = Self(0.5);

    pub fn new(value: f32) -> Result<Self, InvalidSplitRatioError> {
        if !value.is_finite() || !(MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&value) {
            return Err(InvalidSplitRatioError(value));
        }
        Ok(Self(value))
    }

    pub fn clamped(value: f32) -> Self {
        if !value.is_finite() {
            return Self::HALF;
        }
        Self(value.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO))
    }

    pub const fn get(self) -> f32 {
        self.0
    }
}

impl Default for SplitRatio {
    fn default() -> Self {
        Self::HALF
    }
}

impl PartialEq for SplitRatio {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for SplitRatio {}

impl Serialize for SplitRatio {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let rounded = (f64::from(self.0) * 1_000.0).round() / 1_000.0;
        serializer.serialize_f64(rounded)
    }
}

impl<'de> Deserialize<'de> for SplitRatio {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = f32::deserialize(deserializer)?;
        Self::new(value).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Error)]
#[error("split ratio must be finite and within {MIN_SPLIT_RATIO}..={MAX_SPLIT_RATIO}; found {0}")]
pub struct InvalidSplitRatioError(pub f32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentTabSpec {
    #[serde(rename = "id")]
    pub id: TabId,
    #[serde(rename = "selection", default)]
    pub selection: Option<InstrumentSelection>,
    #[serde(rename = "pinned", default)]
    pub pinned: bool,
    #[serde(rename = "config", default)]
    pub config: Option<VersionedWidgetConfig>,
}

impl InstrumentTabSpec {
    pub fn empty() -> Self {
        Self {
            id: TabId::generate(),
            selection: None,
            pinned: true,
            config: None,
        }
    }

    pub fn with_selection(selection: InstrumentSelection, pinned: bool) -> Self {
        Self {
            id: TabId::generate(),
            selection: Some(selection),
            pinned,
            config: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum PaneContentSpec {
    #[serde(rename = "empty")]
    Empty,
    #[serde(rename = "widget")]
    Widget {
        #[serde(rename = "widget_id", deserialize_with = "deserialize_widget_id")]
        widget_id: SmolStr,
        #[serde(rename = "config", default)]
        config: Option<VersionedWidgetConfig>,
    },
    #[serde(rename = "tabbed_widget")]
    TabbedWidget {
        #[serde(rename = "widget_id", deserialize_with = "deserialize_widget_id")]
        widget_id: SmolStr,
        #[serde(rename = "tabs")]
        tabs: Vec<InstrumentTabSpec>,
        #[serde(rename = "active_tab", default)]
        active_tab: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSpec {
    #[serde(rename = "id")]
    pub id: PaneId,
    #[serde(rename = "content")]
    pub content: PaneContentSpec,
    #[serde(rename = "follow_group", default)]
    pub follow_group: Option<FollowGroup>,
}

impl PaneSpec {
    pub fn empty() -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::Empty,
            follow_group: None,
        }
    }

    pub fn widget(widget_id: impl Into<SmolStr>, config: Option<VersionedWidgetConfig>) -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::Widget {
                widget_id: widget_id.into(),
                config,
            },
            follow_group: None,
        }
    }

    pub fn tabbed_widget(
        widget_id: impl Into<SmolStr>,
        tabs: Vec<InstrumentTabSpec>,
        active_tab: usize,
    ) -> Self {
        Self {
            id: PaneId::generate(),
            content: PaneContentSpec::TabbedWidget {
                widget_id: widget_id.into(),
                tabs,
                active_tab,
            },
            follow_group: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum WorkspaceLayout {
    #[serde(rename = "split")]
    Split {
        #[serde(rename = "orientation")]
        orientation: SplitOrientation,
        #[serde(rename = "ratio")]
        ratio: SplitRatio,
        #[serde(rename = "head")]
        head: Box<Self>,
        #[serde(rename = "tail")]
        tail: Box<Self>,
    },
    #[serde(rename = "pane")]
    Pane {
        #[serde(rename = "pane")]
        pane: PaneSpec,
    },
}

impl WorkspaceLayout {
    pub fn single_empty_pane() -> Self {
        Self::Pane {
            pane: PaneSpec::empty(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    #[serde(rename = "id")]
    pub id: WorkspaceId,
    #[serde(rename = "name", deserialize_with = "deserialize_workspace_name")]
    pub name: SmolStr,
    #[serde(rename = "layout")]
    pub layout: WorkspaceLayout,
}

impl WorkspaceEntry {
    pub fn new_empty(name: impl Into<SmolStr>) -> Self {
        Self {
            id: WorkspaceId::generate(),
            name: name.into(),
            layout: WorkspaceLayout::single_empty_pane(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkspacesDocument {
    #[serde(rename = "schema_version")]
    pub schema_version: u32,
    #[serde(rename = "entries")]
    pub entries: Vec<WorkspaceEntry>,
    #[serde(rename = "active")]
    pub active: Option<WorkspaceId>,
}

impl Default for WorkspacesDocument {
    fn default() -> Self {
        Self {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: Vec::new(),
            active: None,
        }
    }
}

impl WorkspacesDocument {
    pub fn single_default(name: impl Into<SmolStr>) -> Self {
        let entry = WorkspaceEntry::new_empty(name);
        let active = Some(entry.id.clone());
        Self {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: vec![entry],
            active,
        }
    }

    pub fn validate(&self) -> Result<(), WorkspacesDocumentError> {
        if self.schema_version == 0 {
            return Err(WorkspacesDocumentError::InvalidSchemaVersion(
                self.schema_version,
            ));
        }
        if self.entries.is_empty() {
            return match &self.active {
                None => Ok(()),
                Some(_) => Err(WorkspacesDocumentError::ActiveWithoutEntries),
            };
        }
        let Some(active) = &self.active else {
            return Err(WorkspacesDocumentError::MissingActiveWorkspace);
        };

        let mut ids = AHashSet::with_capacity(self.entries.len());
        let mut names = AHashSet::with_capacity(self.entries.len());
        for entry in &self.entries {
            if !ids.insert(&entry.id) {
                return Err(WorkspacesDocumentError::DuplicateWorkspaceId(
                    entry.id.clone(),
                ));
            }
            if !names.insert(&entry.name) {
                return Err(WorkspacesDocumentError::DuplicateWorkspaceName(
                    entry.name.clone(),
                ));
            }
            let mut pane_ids = AHashSet::with_capacity(8);
            validate_layout(&entry.layout, &mut pane_ids)?;
        }

        if !ids.contains(active) {
            return Err(WorkspacesDocumentError::UnknownActiveWorkspace(
                active.clone(),
            ));
        }

        Ok(())
    }
}

#[derive(Deserialize)]
struct WorkspacesDocumentFields {
    #[serde(rename = "schema_version")]
    schema_version: u32,
    #[serde(rename = "entries", default)]
    entries: Vec<WorkspaceEntry>,
    #[serde(rename = "active", default)]
    active: Option<WorkspaceId>,
}

impl<'de> Deserialize<'de> for WorkspacesDocument {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = WorkspacesDocumentFields::deserialize(deserializer)?;
        let doc = Self {
            schema_version: fields.schema_version,
            entries: fields.entries,
            active: fields.active,
        };
        doc.validate().map_err(D::Error::custom)?;
        Ok(doc)
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WorkspacesDocumentError {
    #[error("workspaces schema_version must be >= 1; found {0}")]
    InvalidSchemaVersion(u32),
    #[error("an empty workspace list must not name an active workspace")]
    ActiveWithoutEntries,
    #[error("a non-empty workspace list must specify an active workspace id")]
    MissingActiveWorkspace,
    #[error("active workspace `{0}` does not exist")]
    UnknownActiveWorkspace(WorkspaceId),
    #[error("duplicate workspace id `{0}`")]
    DuplicateWorkspaceId(WorkspaceId),
    #[error("duplicate workspace name `{0}`")]
    DuplicateWorkspaceName(SmolStr),
    #[error("duplicate pane id `{0}` inside workspace")]
    DuplicatePaneId(PaneId),
    #[error("tabbed widget pane `{0}` must have at least one tab")]
    EmptyTabs(PaneId),
    #[error("tabbed widget pane `{pane}` active_tab {active} out of bounds for {len} tabs")]
    ActiveTabOutOfBounds {
        pane: PaneId,
        active: usize,
        len: usize,
    },
    #[error("duplicate tab id `{tab}` inside pane `{pane}`")]
    DuplicateTabId { pane: PaneId, tab: TabId },
}

fn validate_layout<'a>(
    layout: &'a WorkspaceLayout,
    pane_ids: &mut AHashSet<&'a PaneId>,
) -> Result<(), WorkspacesDocumentError> {
    match layout {
        WorkspaceLayout::Split { head, tail, .. } => {
            validate_layout(head, pane_ids)?;
            validate_layout(tail, pane_ids)?;
            Ok(())
        }
        WorkspaceLayout::Pane { pane } => {
            if !pane_ids.insert(&pane.id) {
                return Err(WorkspacesDocumentError::DuplicatePaneId(pane.id.clone()));
            }
            if let PaneContentSpec::TabbedWidget {
                tabs, active_tab, ..
            } = &pane.content
            {
                if tabs.is_empty() {
                    return Err(WorkspacesDocumentError::EmptyTabs(pane.id.clone()));
                }
                if *active_tab >= tabs.len() {
                    return Err(WorkspacesDocumentError::ActiveTabOutOfBounds {
                        pane: pane.id.clone(),
                        active: *active_tab,
                        len: tabs.len(),
                    });
                }
                let mut tab_ids = AHashSet::with_capacity(tabs.len());
                for tab in tabs {
                    if !tab_ids.insert(&tab.id) {
                        return Err(WorkspacesDocumentError::DuplicateTabId {
                            pane: pane.id.clone(),
                            tab: tab.id.clone(),
                        });
                    }
                }
            }
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum WorkspaceNameError {
    #[error("a workspace name must not be empty")]
    Empty,
    #[error("another workspace already uses this name")]
    Taken,
}

pub fn validate_workspace_name(name: &str) -> Result<SmolStr, WorkspaceNameError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceNameError::Empty);
    }
    Ok(SmolStr::new(trimmed))
}

fn deserialize_workspace_name<'de, D>(deserializer: D) -> Result<SmolStr, D::Error>
where
    D: Deserializer<'de>,
{
    let stored = SmolStr::deserialize(deserializer)?;
    let name = validate_workspace_name(stored.as_str()).map_err(D::Error::custom)?;
    if name != stored {
        return Err(D::Error::custom(format_args!(
            "workspace name {stored:?} must not have surrounding whitespace"
        )));
    }
    Ok(name)
}

fn deserialize_widget_id<'de, D>(deserializer: D) -> Result<SmolStr, D::Error>
where
    D: Deserializer<'de>,
{
    let id = SmolStr::deserialize(deserializer)?;
    if id.is_empty() {
        return Err(D::Error::custom("widget_id must not be empty"));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use market_participants_model::{
        identifier::{VenueId, VenueScopeId},
        listing::{
            route::{VenueListingKey, VenueRoute},
            venue::VenueListingId,
        },
        market::selection::InstrumentSelection,
    };
    use serde::{
        Deserialize, Serialize,
        de::value::{Error as ValueError, F32Deserializer},
    };
    use serde_json::json;

    use super::*;
    use crate::widget::{WidgetConfig, WidgetConfigSchemaVersion};

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct TabSampleConfig {
        timeframe: u32,
    }

    impl WidgetConfig for TabSampleConfig {
        const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
    }

    fn selection(digit: char) -> InstrumentSelection {
        let value = format!("listing-id/v1/{}", digit.to_string().repeat(64));
        InstrumentSelection {
            listing: VenueListingKey::new(
                VenueRoute::new(
                    VenueId::Binance,
                    VenueScopeId::new("spot").expect("valid scope"),
                ),
                VenueListingId::from_identity_value(&value).expect("valid listing id"),
            ),
        }
    }

    #[test]
    fn follow_group_strictly_allows_one_through_nine() {
        assert!(FollowGroup::new(0).is_err());
        assert!(FollowGroup::new(10).is_err());
        for (idx, group) in FollowGroup::ALL.iter().enumerate() {
            assert_eq!(group.number(), (idx + 1) as u8);
            assert_eq!(group.index(), idx);
            let encoded = serde_json::to_string(group).expect("encode");
            let decoded: FollowGroup = serde_json::from_str(&encoded).expect("decode");
            assert_eq!(decoded, *group);
        }
        assert!(serde_json::from_str::<FollowGroup>("0").is_err());
        assert!(serde_json::from_str::<FollowGroup>("10").is_err());
    }

    #[test]
    fn split_ratio_rejects_nan_and_out_of_bounds() {
        assert!(SplitRatio::new(f32::NAN).is_err());
        assert!(SplitRatio::new(f32::INFINITY).is_err());
        assert!(SplitRatio::new(0.0).is_err());
        assert!(SplitRatio::new(1.0).is_err());
        assert!(SplitRatio::deserialize(F32Deserializer::<ValueError>::new(f32::NAN)).is_err());
        assert_eq!(SplitRatio::clamped(f32::NAN), SplitRatio::HALF);
        assert_eq!(
            SplitRatio::new(0.35).expect("valid"),
            SplitRatio::new(0.35).expect("valid")
        );
    }

    #[test]
    fn default_panes_always_start_with_follow_group_none() {
        assert_eq!(PaneSpec::empty().follow_group, None);
        assert_eq!(PaneSpec::widget("kytrix.news", None).follow_group, None);
        assert_eq!(
            PaneSpec::tabbed_widget("kytrix.candlestick", vec![InstrumentTabSpec::empty()], 0)
                .follow_group,
            None
        );
    }

    #[test]
    fn workspaces_document_round_trips_split_tabs_and_follow_group() {
        let ws1 = WorkspaceId::new_static("ws-1");
        let ws2 = WorkspaceId::new_static("ws-2");
        let cfg = VersionedWidgetConfig::encode(&TabSampleConfig { timeframe: 60 })
            .expect("encode config");
        let mut candle_pane = PaneSpec::tabbed_widget(
            "kytrix.candlestick",
            vec![
                InstrumentTabSpec {
                    id: TabId::new_static("tab-btc"),
                    selection: Some(selection('a')),
                    pinned: true,
                    config: Some(cfg),
                },
                InstrumentTabSpec {
                    id: TabId::new_static("tab-sol"),
                    selection: Some(selection('b')),
                    pinned: false,
                    config: None,
                },
            ],
            1,
        );
        candle_pane.follow_group = Some(FollowGroup::GROUP_1);

        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: vec![
                WorkspaceEntry {
                    id: ws1.clone(),
                    name: SmolStr::new_static("Primary"),
                    layout: WorkspaceLayout::Split {
                        orientation: SplitOrientation::Horizontal,
                        ratio: SplitRatio::new(0.65).expect("valid"),
                        head: Box::new(WorkspaceLayout::Pane { pane: candle_pane }),
                        tail: Box::new(WorkspaceLayout::single_empty_pane()),
                    },
                },
                WorkspaceEntry {
                    id: ws2,
                    name: SmolStr::new_static("Macro"),
                    layout: WorkspaceLayout::single_empty_pane(),
                },
            ],
            active: Some(ws1),
        };

        let raw = serde_json::to_string_pretty(&doc).expect("serialize");
        let decoded: WorkspacesDocument = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(decoded, doc);
    }

    #[test]
    fn invalid_documents_are_rejected() {
        assert!(
            serde_json::from_value::<WorkspacesDocument>(json!({
                "schema_version": 0,
                "entries": [],
                "active": null
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<WorkspacesDocument>(json!({
                "schema_version": 1,
                "entries": [{
                    "id": "ws-1",
                    "name": "One",
                    "layout": {
                        "kind": "pane",
                        "pane": {
                            "id": "p-1",
                            "content": {
                                "kind": "tabbed_widget",
                                "widget_id": "kytrix.candlestick",
                                "tabs": [],
                                "active_tab": 0
                            }
                        }
                    }
                }],
                "active": "ws-1"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<WorkspacesDocument>(json!({
                "schema_version": 1,
                "entries": [{
                    "id": "ws-1",
                    "name": "One",
                    "layout": {
                        "kind": "pane",
                        "pane": {
                            "id": "p-1",
                            "content": {
                                "kind": "tabbed_widget",
                                "widget_id": "kytrix.candlestick",
                                "tabs": [{ "id": "t-1" }],
                                "active_tab": 2
                            }
                        }
                    }
                }],
                "active": "ws-1"
            }))
            .is_err()
        );
    }
}
