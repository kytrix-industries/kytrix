mod fetch;
mod partial;
mod provider;
mod range;
mod release;

#[cfg(test)]
mod download_tests;

pub use partial::partial_path;
pub use provider::DownloadProvider;
pub use range::{ContentRange, extract_validator, parse_content_range};
pub use release::{DEFAULT_MANIFEST_URL, DEFAULT_RELEASES_PAGE_URL, HttpReleaseFetcher};
