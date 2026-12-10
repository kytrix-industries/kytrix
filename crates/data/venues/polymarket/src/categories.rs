use market_model::{MarketError, PredictionCategory};
use smol_str::{SmolStr, format_smolstr};

use crate::gamma::GammaTagDto;

pub(crate) struct CategorySpec {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) tag_id: &'static str,
}

const CATEGORIES: [CategorySpec; 8] = [
    CategorySpec {
        key: "politics",
        label: "Politics",
        tag_id: "2",
    },
    CategorySpec {
        key: "sports",
        label: "Sports",
        tag_id: "1",
    },
    CategorySpec {
        key: "crypto",
        label: "Crypto",
        tag_id: "21",
    },
    CategorySpec {
        key: "finance",
        label: "Finance",
        tag_id: "120",
    },
    CategorySpec {
        key: "economy",
        label: "Economy",
        tag_id: "100328",
    },
    CategorySpec {
        key: "tech",
        label: "Tech",
        tag_id: "1401",
    },
    CategorySpec {
        key: "culture",
        label: "Culture",
        tag_id: "596",
    },
    CategorySpec {
        key: "world",
        label: "World",
        tag_id: "101970",
    },
];

pub(crate) fn all_categories() -> Vec<PredictionCategory> {
    CATEGORIES
        .iter()
        .map(|spec| PredictionCategory {
            key: SmolStr::new_static(spec.key),
            label: SmolStr::new_static(spec.label),
        })
        .collect()
}

pub(crate) fn other_category() -> PredictionCategory {
    PredictionCategory {
        key: SmolStr::new_static("other"),
        label: SmolStr::new_static("Other"),
    }
}

pub(crate) fn resolve_category_filter(
    raw: Option<&str>,
) -> Result<Option<&'static CategorySpec>, MarketError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(None);
    }
    CATEGORIES
        .iter()
        .find(|spec| spec.key.eq_ignore_ascii_case(trimmed) || spec.tag_id == trimmed)
        .map(Some)
        .ok_or_else(|| MarketError::InvalidRequest {
            reason: format_smolstr!("unsupported polymarket category `{trimmed}`"),
        })
}

pub(crate) fn classify_tags(tags: &[GammaTagDto]) -> PredictionCategory {
    for tag in tags {
        let tag_id = tag.id.as_ref().map(|id| id.to_smol_str());
        if let Some(id_str) = tag_id.as_deref()
            && let Some(spec) = CATEGORIES.iter().find(|spec| spec.tag_id == id_str)
        {
            return PredictionCategory {
                key: SmolStr::new_static(spec.key),
                label: SmolStr::new_static(spec.label),
            };
        }
        if let Some(slug) = tag.slug.as_deref().map(str::trim)
            && let Some(spec) = CATEGORIES
                .iter()
                .find(|spec| spec.key.eq_ignore_ascii_case(slug))
        {
            return PredictionCategory {
                key: SmolStr::new_static(spec.key),
                label: SmolStr::new_static(spec.label),
            };
        }
    }
    other_category()
}
