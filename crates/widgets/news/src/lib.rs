pub mod config;
pub mod model;
pub mod service;
pub mod sound;
pub mod ui;
pub mod view;
mod widget;

pub use crate::{
    config::NewsConfig,
    model::{
        MAX_NEWS_ITEMS, NewsCategory, NewsError, NewsFeed, NewsItem, NewsSnapshot, NewsWarm,
        extract_first_url, format_timestamp, sign_in_notice, strip_paragraph_markup,
    },
    sound::{
        DefaultNewsSoundPlayer, NewsSoundPlayer, NewsSoundPlayerHandle, SOUND_THROTTLE_INTERVAL,
        SoundThrottle,
    },
    ui::{ROW_ESTIMATE_HEIGHT, category_badge_tone, sound_toggle_icon},
    widget::NewsWidget,
};
