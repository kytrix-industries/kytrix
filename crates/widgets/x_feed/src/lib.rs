pub mod config;
pub mod dialog;
pub mod media;
pub mod model;
pub mod service;
pub mod ui;
pub mod view;
mod widget;

pub use crate::{
    config::XFeedConfig,
    media::{
        DecodedMediaAsset, MEDIA_MAX_BYTES, MEDIA_URL_MAX_BYTES, XMediaError, fetch_and_decode,
        plausible_media_url,
    },
    model::{
        DialogError, DialogNotice, DialogPage, EntitlementQuota, MAX_TWEETS, MediaEntry,
        SelectionData, TweetAuthor, TweetFeed, TweetItem, TweetMediaItem, TweetMediaKind,
        TweetReferenceItem, TweetText, TweetTextLink, X_ENTITLEMENT_KEY, XFeedError, XFeedWarm,
        extract_entitlement_quota, format_absolute_time, format_count, format_tweet_time,
        selection_matches_filter, tweet_url, valid_search_query,
    },
    widget::XFeedWidget,
};
