use std::{collections::VecDeque, ops::Range, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{
    domains::{
        MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS, XMedia, XPost, XPostReference, XPostsBatch,
        XSelection, XSelectionStatus, XSelectionsPage, XTextSegment, XUserProfile,
    },
    error::{KytrixError, MutationUnknown},
    session::{EntitlementValue, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::{
    kit::icon::IconName,
    resources::{DecodedImage, ResourceId},
};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

use crate::media::plausible_media_url;

pub const MAX_TWEETS: usize = 50;
pub const MAX_TWEET_AUTHORS: usize = 3;
pub const MAX_SEARCH_QUERY_BYTES: usize = 100;
pub const MAX_MEDIA_URLS: usize =
    MAX_TWEETS * MAX_TWEET_AUTHORS * 5 + MAX_X_SELECTIONS + MAX_X_SEARCH_PROFILES;
pub const X_ENTITLEMENT_KEY: &str = "x";

#[derive(Clone, Debug)]
pub enum MediaEntry {
    Loading,
    Ready {
        resource_id: ResourceId,
        image: Arc<DecodedImage>,
    },
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetAuthor {
    pub username: SmolStr,
    pub display_name: SmolStr,
    pub avatar_url: SmolStr,
    pub verified: bool,
    pub revision: u64,
}

impl From<XUserProfile> for TweetAuthor {
    fn from(profile: XUserProfile) -> Self {
        Self {
            username: profile.username,
            display_name: profile.display_name,
            avatar_url: profile.avatar_url,
            verified: profile.verified,
            revision: profile.revision,
        }
    }
}

impl TweetAuthor {
    pub fn fallback(x_user_id: &str) -> Self {
        Self {
            username: SmolStr::new(x_user_id),
            display_name: format_smolstr!("@{x_user_id}"),
            avatar_url: SmolStr::new_static(""),
            verified: false,
            revision: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TweetMediaKind {
    Image,
    Video,
    Gif,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetMediaItem {
    pub kind: TweetMediaKind,
    pub url: SmolStr,
    pub width: u32,
    pub height: u32,
    pub poster_only: bool,
}

impl TweetMediaItem {
    pub fn aspect_ratio(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            16.0 / 9.0
        } else {
            (self.width as f32 / self.height as f32).clamp(0.5, 2.5)
        }
    }
}

impl From<XMedia> for TweetMediaItem {
    fn from(media: XMedia) -> Self {
        match media {
            XMedia::Image {
                image_url,
                width,
                height,
            } => Self {
                kind: TweetMediaKind::Image,
                url: image_url,
                width,
                height,
                poster_only: false,
            },
            XMedia::Video {
                thumbnail_url,
                width,
                height,
                ..
            } => Self {
                kind: TweetMediaKind::Video,
                url: thumbnail_url,
                width,
                height,
                poster_only: false,
            },
            XMedia::Gif {
                animation_url,
                image_url,
                width,
                height,
            } => {
                let poster_only =
                    animation_url != image_url && !is_animated_image_url(image_url.as_str());
                Self {
                    kind: TweetMediaKind::Gif,
                    url: image_url,
                    width,
                    height,
                    poster_only,
                }
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetTextLink {
    pub range: Range<usize>,
    pub url: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetText {
    pub text: SmolStr,
    pub links: Arc<[TweetTextLink]>,
}

impl TweetText {
    pub fn from_segments(segments: Vec<XTextSegment>) -> Self {
        let capacity = segments.iter().map(|segment| segment.text.len()).sum();
        let mut text = String::with_capacity(capacity);
        let mut links = Vec::with_capacity(segments.len());
        for segment in segments {
            let start = text.len();
            text.push_str(segment.text.as_str());
            if let Some(url) = segment.url {
                links.push(TweetTextLink {
                    range: start..text.len(),
                    url,
                });
            }
        }
        Self {
            text: SmolStr::new(text),
            links: links.into(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TweetReferenceItem {
    Repost(Arc<TweetItem>),
    Quote(Arc<TweetItem>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetItem {
    pub tweet_id: SmolStr,
    pub timestamp: i64,
    pub x_user_id: SmolStr,
    pub text: TweetText,
    pub reference: Option<TweetReferenceItem>,
    pub media: Arc<[TweetMediaItem]>,
}

impl TweetItem {
    pub fn displayed(&self) -> (&Self, bool) {
        match self.reference.as_ref() {
            Some(TweetReferenceItem::Repost(inner)) => (inner, true),
            Some(TweetReferenceItem::Quote(_)) | None => (self, false),
        }
    }

    pub fn quoted(&self) -> Option<&Arc<Self>> {
        match self.reference.as_ref() {
            Some(TweetReferenceItem::Quote(quoted)) => Some(quoted),
            Some(TweetReferenceItem::Repost(_)) | None => None,
        }
    }
}

impl From<XPost> for TweetItem {
    fn from(post: XPost) -> Self {
        Self {
            tweet_id: post.post_id,
            timestamp: post.timestamp.as_i64(),
            x_user_id: post.x_user_id,
            text: TweetText::from_segments(post.text_segments),
            media: post
                .media
                .into_iter()
                .map(TweetMediaItem::from)
                .collect::<Vec<_>>()
                .into(),
            reference: post.reference.map(|reference| match reference {
                XPostReference::Repost(inner) => {
                    TweetReferenceItem::Repost(Arc::new(TweetItem::from(*inner)))
                }
                XPostReference::Quote(inner) => {
                    TweetReferenceItem::Quote(Arc::new(TweetItem::from(*inner)))
                }
            }),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TweetFeed {
    items: VecDeque<Arc<TweetItem>>,
    profiles: AHashMap<SmolStr, TweetAuthor>,
    pending_profiles: VecDeque<SmolStr>,
}

impl TweetFeed {
    pub fn new() -> Self {
        Self {
            items: VecDeque::with_capacity(MAX_TWEETS),
            profiles: AHashMap::with_capacity(MAX_TWEETS * MAX_TWEET_AUTHORS),
            pending_profiles: VecDeque::with_capacity(MAX_TWEET_AUTHORS),
        }
    }

    pub fn from_warm(
        tweets: Vec<Arc<TweetItem>>,
        profiles: AHashMap<SmolStr, TweetAuthor>,
    ) -> Self {
        let mut feed = Self::new();
        feed.profiles = profiles;
        for item in tweets.into_iter().take(MAX_TWEETS) {
            let _ = feed.push_item(item);
        }
        let _ = feed.prune_profiles();
        feed
    }

    pub fn accept_batch(&mut self, batch: XPostsBatch) -> bool {
        let mut changed = false;
        for post in batch.posts {
            if self.push(post).is_some() {
                changed = true;
            }
        }
        if self.prune_profiles() {
            changed = true;
        }
        for profile in batch.profiles {
            if self.upsert_profile(profile) {
                changed = true;
            }
        }
        if self.prune_profiles() {
            changed = true;
        }
        changed
    }

    pub fn push(&mut self, post: XPost) -> Option<usize> {
        self.push_item(Arc::new(TweetItem::from(post)))
    }

    pub fn push_item(&mut self, item: Arc<TweetItem>) -> Option<usize> {
        if self
            .items
            .iter()
            .any(|current| current.tweet_id == item.tweet_id)
        {
            return None;
        }
        let insertion = self.items.iter().position(|current| {
            current.timestamp < item.timestamp
                || (current.timestamp == item.timestamp
                    && numeric_id_gt(item.tweet_id.as_str(), current.tweet_id.as_str()))
        });
        if self.items.len() == MAX_TWEETS && insertion.is_none() {
            return None;
        }
        if self.items.len() == MAX_TWEETS {
            self.items.pop_back();
        }
        let index = match insertion {
            Some(index) => {
                self.items.insert(index, item);
                index
            }
            None => {
                let index = self.items.len();
                self.items.push_back(item);
                index
            }
        };
        Some(index)
    }

    pub fn upsert_profile(&mut self, profile: XUserProfile) -> bool {
        let x_user_id = profile.x_user_id.clone();
        let author = TweetAuthor::from(profile);
        let evicted = if self
            .items
            .iter()
            .any(|tweet| contains_author(tweet, x_user_id.as_str()))
        {
            if let Some(index) = self
                .pending_profiles
                .iter()
                .position(|pending| pending == &x_user_id)
            {
                self.pending_profiles.remove(index);
            }
            false
        } else {
            self.track_pending_profile(&x_user_id)
        };
        if let Some(current) = self.profiles.get(&x_user_id)
            && (current == &author
                || author.revision < current.revision
                || (author.revision != 0 && author.revision == current.revision))
        {
            return evicted;
        }
        self.profiles.insert(x_user_id, author);
        true
    }

    fn track_pending_profile(&mut self, x_user_id: &SmolStr) -> bool {
        if let Some(index) = self
            .pending_profiles
            .iter()
            .position(|pending| pending == x_user_id)
        {
            self.pending_profiles.remove(index);
        }
        self.pending_profiles.push_back(x_user_id.clone());
        if self.pending_profiles.len() <= MAX_TWEET_AUTHORS {
            return false;
        }
        let Some(evicted) = self.pending_profiles.pop_front() else {
            return false;
        };
        self.profiles.remove(&evicted).is_some()
    }

    pub fn prune_profiles(&mut self) -> bool {
        let mut visible = AHashSet::with_capacity(MAX_TWEETS * MAX_TWEET_AUTHORS);
        for item in &self.items {
            collect_author_ids(item, &mut visible);
        }
        let prev = self.profiles.len();
        self.profiles
            .retain(|x_user_id, _| visible.contains(x_user_id.as_str()));
        self.pending_profiles.clear();
        self.profiles.len() != prev
    }

    pub fn author(&self, x_user_id: &str) -> TweetAuthor {
        self.profiles
            .get(x_user_id)
            .cloned()
            .unwrap_or_else(|| TweetAuthor::fallback(x_user_id))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Arc<TweetItem>> {
        self.items.get(index)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.profiles.clear();
        self.pending_profiles.clear();
    }

    pub fn to_vec(&self) -> Vec<Arc<TweetItem>> {
        self.items.iter().cloned().collect()
    }

    pub fn profiles_clone(&self) -> AHashMap<SmolStr, TweetAuthor> {
        self.profiles.clone()
    }

    pub fn media_urls(&self) -> Vec<SmolStr> {
        let mut urls = Vec::with_capacity(self.items.len() * 4);
        let mut seen = AHashSet::with_capacity(self.items.len() * 4);
        for tweet in &self.items {
            collect_media_urls(tweet, &self.profiles, &mut urls, &mut seen);
            if urls.len() >= MAX_MEDIA_URLS {
                break;
            }
        }
        urls
    }
}

fn collect_author_ids<'a>(tweet: &'a TweetItem, ids: &mut AHashSet<&'a str>) {
    ids.insert(tweet.x_user_id.as_str());
    if let Some(TweetReferenceItem::Repost(inner) | TweetReferenceItem::Quote(inner)) =
        tweet.reference.as_ref()
    {
        collect_author_ids(inner, ids);
    }
}

fn contains_author(tweet: &TweetItem, x_user_id: &str) -> bool {
    if tweet.x_user_id == x_user_id {
        return true;
    }
    match tweet.reference.as_ref() {
        Some(TweetReferenceItem::Repost(inner) | TweetReferenceItem::Quote(inner)) => {
            contains_author(inner, x_user_id)
        }
        None => false,
    }
}

fn collect_media_urls(
    tweet: &TweetItem,
    profiles: &AHashMap<SmolStr, TweetAuthor>,
    urls: &mut Vec<SmolStr>,
    seen: &mut AHashSet<SmolStr>,
) {
    if let Some(author) = profiles.get(&tweet.x_user_id) {
        push_plausible_url(author.avatar_url.as_str(), urls, seen);
    }
    for media in tweet.media.iter() {
        if urls.len() >= MAX_MEDIA_URLS {
            return;
        }
        push_plausible_url(media.url.as_str(), urls, seen);
    }
    if let Some(TweetReferenceItem::Repost(inner) | TweetReferenceItem::Quote(inner)) =
        tweet.reference.as_ref()
    {
        collect_media_urls(inner, profiles, urls, seen);
    }
}

pub fn push_plausible_url(url: &str, urls: &mut Vec<SmolStr>, seen: &mut AHashSet<SmolStr>) {
    if urls.len() >= MAX_MEDIA_URLS || !plausible_media_url(url) {
        return;
    }
    let key = SmolStr::new(url);
    if seen.insert(key.clone()) {
        urls.push(key);
    }
}

fn numeric_id_gt(left: &str, right: &str) -> bool {
    left.len() > right.len() || (left.len() == right.len() && left > right)
}

fn is_animated_image_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or_default();
    path.ends_with(".gif")
        || path.ends_with(".webp")
        || lower.split_once('?').is_some_and(|(_, query)| {
            query
                .split('&')
                .any(|field| matches!(field.split_once('='), Some(("format", "gif" | "webp"))))
        })
}

pub fn tweet_url(username: &str, tweet_id: &str) -> SmolStr {
    format_smolstr!("https://x.com/{username}/status/{tweet_id}")
}

pub fn valid_search_query(query: &str) -> bool {
    let trimmed = query.trim();
    !trimmed.is_empty()
        && trimmed.len() <= MAX_SEARCH_QUERY_BYTES
        && !trimmed.chars().any(char::is_control)
}

pub fn format_absolute_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|time| time.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |time| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    time.year(),
                    u8::from(time.month()),
                    time.day(),
                    time.hour(),
                    time.minute(),
                    time.second()
                )
            },
        )
}

pub fn format_tweet_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    format_absolute_time(timestamp_ms, zone)
}

pub fn format_count(value: u64) -> SmolStr {
    let digits = value.to_string();
    if digits.len() <= 3 {
        return SmolStr::new(digits);
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        let remaining = digits.len() - idx;
        if idx > 0 && remaining.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    SmolStr::new(out)
}

pub fn format_followers_following(profile: &XUserProfile, lang: &LanguageState) -> SmolStr {
    let followers = format_count(profile.followers_count);
    let following = format_count(profile.following_count);
    if profile.followers_count == 1 {
        t!(
            lang.translate(),
            "widget.x_feed.followers_following_one_follower",
            followers = followers,
            following = following
        )
    } else {
        t!(
            lang.translate(),
            "widget.x_feed.followers_following",
            followers = followers,
            following = following
        )
    }
}

pub fn selection_status_label(status: XSelectionStatus, lang: &LanguageState) -> SmolStr {
    match status {
        XSelectionStatus::Active => lang.text("widget.x_feed.active"),
        XSelectionStatus::Pending => lang.text("widget.x_feed.pending"),
        XSelectionStatus::Paused => lang.text("widget.x_feed.paused"),
    }
}

pub fn selection_username<'a>(
    selection: &'a XSelection,
    hints: &'a AHashMap<SmolStr, SmolStr>,
) -> Option<&'a str> {
    match selection.profile.as_ref() {
        Some(profile) => Some(profile.username.as_str()),
        None => hints.get(&selection.x_user_id).map(SmolStr::as_str),
    }
}

pub fn selection_matches_filter(
    selection: &XSelection,
    hints: &AHashMap<SmolStr, SmolStr>,
    filter: &str,
) -> bool {
    let query = filter.trim();
    if query.is_empty() {
        return true;
    }
    let needle = query.to_ascii_lowercase();
    if selection.x_user_id.to_ascii_lowercase().contains(&needle) {
        return true;
    }
    if let Some(profile) = selection.profile.as_ref()
        && (profile.username.to_ascii_lowercase().contains(&needle)
            || profile.display_name.to_ascii_lowercase().contains(&needle))
    {
        return true;
    }
    if let Some(hint) = hints.get(&selection.x_user_id)
        && hint.to_ascii_lowercase().contains(&needle)
    {
        return true;
    }
    false
}

pub fn retain_unnamed_hints(
    hints: &AHashMap<SmolStr, SmolStr>,
    selections: &[XSelection],
) -> AHashMap<SmolStr, SmolStr> {
    let mut retained = AHashMap::with_capacity(hints.len());
    for (x_user_id, username) in hints {
        let unnamed = selections
            .iter()
            .any(|selection| selection.profile.is_none() && selection.x_user_id == *x_user_id);
        if unnamed {
            retained.insert(x_user_id.clone(), username.clone());
        }
    }
    retained
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntitlementQuota {
    Limited(u32),
    Unlimited,
}

pub fn extract_entitlement_quota(entitlements: &SessionEntitlements) -> Option<EntitlementQuota> {
    match entitlements.values.get(X_ENTITLEMENT_KEY)? {
        EntitlementValue::Limit(limit) => Some(EntitlementQuota::Limited(*limit)),
        EntitlementValue::Enabled(false) => Some(EntitlementQuota::Limited(0)),
        EntitlementValue::Enabled(true) => Some(EntitlementQuota::Unlimited),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionData {
    selections: Arc<[XSelection]>,
    limit: usize,
}

impl SelectionData {
    pub fn from_page(page: XSelectionsPage) -> Self {
        Self {
            selections: page.selections.into(),
            limit: page.limit,
        }
    }

    pub fn selections(&self) -> &[XSelection] {
        &self.selections
    }

    pub fn len(&self) -> usize {
        self.selections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selections.is_empty()
    }

    pub const fn limit(&self) -> usize {
        self.limit
    }

    pub fn contains_username(&self, username: &str, hints: &AHashMap<SmolStr, SmolStr>) -> bool {
        self.selections.iter().any(|selection| {
            selection_username(selection, hints)
                .is_some_and(|name| name.eq_ignore_ascii_case(username))
        })
    }

    pub fn contains_user_id(&self, x_user_id: &str) -> bool {
        self.selections
            .iter()
            .any(|selection| selection.x_user_id == x_user_id)
    }

    pub fn with_added(&self, selection: XSelection) -> Self {
        let mut next = Vec::with_capacity(self.selections.len() + 1);
        next.extend(
            self.selections
                .iter()
                .filter(|current| current.x_user_id != selection.x_user_id)
                .cloned(),
        );
        next.push(selection);
        Self {
            selections: next.into(),
            limit: self.limit,
        }
    }

    pub fn with_deleted(&self, x_user_id: &str) -> Self {
        let next: Vec<XSelection> = self
            .selections
            .iter()
            .filter(|current| current.x_user_id != x_user_id)
            .cloned()
            .collect();
        Self {
            selections: next.into(),
            limit: self.limit,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DialogPage {
    #[default]
    Monitored,
    Add,
}

#[derive(Clone, Debug)]
pub struct XFeedWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_quota: Option<EntitlementQuota>,
    pub session_quota_override: Option<EntitlementQuota>,
    pub tweets: Vec<Arc<TweetItem>>,
    pub profiles: AHashMap<SmolStr, TweetAuthor>,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum XFeedError {
    #[error("the X timeline stream is unavailable")]
    Unavailable,
    #[error("the X service failed: {0}")]
    Service(#[from] KytrixError),
    #[error("the X stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl XFeedError {
    pub const fn is_entitlement_required(&self) -> bool {
        matches!(
            self,
            Self::Service(KytrixError::EntitlementRequired)
                | Self::StreamClosed(StreamCloseReason::EntitlementRequired)
        )
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Service(error) => error.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Unavailable => lang.text("widget.x_feed.stream_unavailable"),
            Self::Service(error) => lang.text(error.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogError {
    InvalidSearchQuery,
    AlreadyMonitored,
    ProtectedAccount,
    QuotaFull { current: usize, limit: usize },
    StreamUnavailable,
    Service(KytrixError),
    Unknown(MutationUnknown),
}

impl DialogError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InvalidSearchQuery => lang.text("widget.x_feed.invalid_search_query"),
            Self::AlreadyMonitored => lang.text("widget.x_feed.already_monitored"),
            Self::ProtectedAccount => lang.text("widget.x_feed.protected_account"),
            Self::QuotaFull { .. } => lang.text("widget.x_feed.quota_exceeded"),
            Self::StreamUnavailable => lang.text("widget.x_feed.stream_unavailable"),
            Self::Service(error) => lang.text(error.i18n_key()),
            Self::Unknown(error) => lang.text(error.i18n_key()),
        }
    }

    pub fn detail(&self) -> Option<SmolStr> {
        match self {
            Self::QuotaFull { current, limit } => Some(format_smolstr!("{current}/{limit}")),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogNotice {
    Added,
    Error(DialogError),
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

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.x_feed.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_accounts_notice() -> NoticeSpec {
    NoticeSpec::new(LocalizedText::key("widget.x_feed.empty_accounts"))
        .with_description(LocalizedText::key("widget.x_feed.manage"))
        .with_icon(Some(IconName::Globe))
}
