use std::sync::Arc;

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use kytrix_model::{
    domains::{NewsItem as StreamNewsItem, NewsKind, NewsSource},
    error::KytrixError,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_NEWS_ITEMS: usize = 50;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NewsCategory {
    General,
    Crypto,
    Political,
}

impl NewsCategory {
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::General => "widget.news.general",
            Self::Crypto => "widget.news.crypto",
            Self::Political => "widget.news.political",
        }
    }
}

impl From<NewsKind> for NewsCategory {
    fn from(kind: NewsKind) -> Self {
        match kind {
            NewsKind::General => Self::General,
            NewsKind::Crypto => Self::Crypto,
            NewsKind::Political => Self::Political,
        }
    }
}

pub const fn news_source_label(source: NewsSource) -> &'static str {
    match source {
        NewsSource::Telegram => "Telegram",
        NewsSource::FinancialJuice => "FinancialJuice",
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewsItem {
    pub id: u64,
    pub wire_id: SmolStr,
    pub timestamp: i64,
    pub title: Option<SmolStr>,
    pub content: SmolStr,
    pub category: NewsCategory,
    pub source: NewsSource,
    pub channel: Option<SmolStr>,
    pub url: Option<SmolStr>,
}

impl NewsItem {
    pub fn from_event(id: u64, event: StreamNewsItem) -> Self {
        let title = event
            .title
            .map(|t| SmolStr::new(t.trim()))
            .filter(|t| !t.is_empty());
        let channel = event
            .channel
            .map(|c| SmolStr::new(c.trim()))
            .filter(|c| !c.is_empty());
        let url = event
            .url
            .map(|u| SmolStr::new(u.trim()))
            .filter(|u| !u.is_empty())
            .or_else(|| extract_first_url(event.content.as_str()));
        Self {
            id,
            wire_id: event.id,
            timestamp: event.published_at_ms.as_i64(),
            title,
            content: event.content,
            category: NewsCategory::from(event.kind),
            source: event.source,
            channel,
            url,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NewsSnapshot {
    pub items: Arc<[NewsItem]>,
    pub lead_id: Option<u64>,
    pub from_snapshot: bool,
}

impl NewsSnapshot {
    pub fn items(&self) -> &[NewsItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NewsFeed {
    items: Vec<NewsItem>,
    next_id: u64,
}

impl NewsFeed {
    pub fn new() -> Self {
        Self {
            items: Vec::with_capacity(MAX_NEWS_ITEMS),
            next_id: 0,
        }
    }

    pub fn from_items(mut items: Vec<NewsItem>) -> Self {
        items.truncate(MAX_NEWS_ITEMS);
        let next_id = items.iter().map(|item| item.id).max().unwrap_or(0);
        Self { items, next_id }
    }

    pub fn items(&self) -> &[NewsItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn lead_id(&self) -> Option<u64> {
        self.items.first().map(|item| item.id)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn push(&mut self, event: StreamNewsItem) -> bool {
        if !event.id.is_empty() && self.items.iter().any(|current| current.wire_id == event.id) {
            return false;
        }
        let published_at = event.published_at_ms.as_i64();
        if self.items.len() == MAX_NEWS_ITEMS
            && self
                .items
                .last()
                .is_some_and(|oldest| published_at < oldest.timestamp)
        {
            return false;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let item = NewsItem::from_event(self.next_id, event);
        let insertion = self
            .items
            .iter()
            .position(|current| current.timestamp <= item.timestamp);
        if self.items.len() == MAX_NEWS_ITEMS {
            self.items.pop();
        }
        match insertion {
            Some(index) => self.items.insert(index, item),
            None => self.items.push(item),
        }
        true
    }

    pub fn replace_snapshot(&mut self, events: Vec<StreamNewsItem>) {
        self.items.clear();
        for event in events {
            let _ = self.push(event);
        }
    }

    pub fn snapshot(&self, from_snapshot: bool) -> NewsSnapshot {
        let lead_id = self.lead_id();
        let items: Arc<[NewsItem]> = self.items.as_slice().into();
        NewsSnapshot {
            items,
            lead_id,
            from_snapshot,
        }
    }

    pub fn replace_from_snapshot(&mut self, snapshot: &NewsSnapshot) -> bool {
        let prev_lead = self.lead_id();
        self.items.clear();
        self.items
            .extend(snapshot.items.iter().take(MAX_NEWS_ITEMS).cloned());
        if let Some(max_id) = self.items.iter().map(|item| item.id).max()
            && max_id > self.next_id
        {
            self.next_id = max_id;
        }
        let next_lead = self.lead_id();
        next_lead.is_some() && next_lead != prev_lead
    }
}

#[derive(Clone, Debug)]
pub struct NewsWarm {
    pub account_id: SmolStr,
    pub items: Vec<NewsItem>,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum NewsError {
    #[error("news access requires an active subscription")]
    EntitlementRequired,
    #[error("the Kytrix service connector is unavailable")]
    Unavailable,
    #[error("the Kytrix service request failed: {0}")]
    Service(KytrixError),
    #[error("the news stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl From<KytrixError> for NewsError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for NewsError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl NewsError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Service(error) => error.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.news.entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::Service(error) => lang.text(error.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        let mut spec = FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        );
        if self.is_entitlement_required() {
            spec.retry_label = Some(LocalizedText::key("widget.news.view_plans"));
        }
        spec
    }
}

pub fn format_timestamp(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

pub fn extract_first_url(content: &str) -> Option<SmolStr> {
    for raw in content.split_whitespace() {
        let trimmed = raw.trim_start_matches(['(', '[', '<', '"', '\'']);
        let candidate =
            trimmed.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\'']);
        let rest = candidate
            .strip_prefix("https://")
            .or_else(|| candidate.strip_prefix("http://"));
        if let Some(rest) = rest
            && rest.len() >= 3
            && !rest.starts_with('/')
            && rest.contains('.')
        {
            return Some(SmolStr::new(candidate));
        }
    }
    None
}

pub fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .or_else(|| trimmed.strip_prefix("<p>"))
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}

pub fn sign_in_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.news.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}
