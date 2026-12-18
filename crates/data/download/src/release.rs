use std::sync::Arc;

use data_core::download::{BoxFuture, ReleaseFetchError, ReleaseFetcher, ReleaseManifest};
use http::{HeaderMap, HeaderValue, StatusCode, header::ACCEPT};
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError, http::HttpProfile, hub::TransportHub, proxy::router::RouteKey,
};
use url::Url;

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/kytrix-industries/kytrix/releases/latest/download/latest.json";
pub const DEFAULT_RELEASES_PAGE_URL: &str =
    "https://github.com/kytrix-industries/kytrix/releases/latest";

pub struct HttpReleaseFetcher {
    transport: Arc<TransportHub>,
    manifest_url: Url,
    route_key: RouteKey,
    platform: SmolStr,
}

impl HttpReleaseFetcher {
    pub fn new(
        transport: Arc<TransportHub>,
        manifest_url: Url,
        route_key: RouteKey,
        platform: impl Into<SmolStr>,
    ) -> Self {
        Self {
            transport,
            manifest_url,
            route_key,
            platform: platform.into(),
        }
    }

    pub fn with_default_url(transport: Arc<TransportHub>, route_key: RouteKey) -> Self {
        let manifest_url = Url::parse(DEFAULT_MANIFEST_URL).expect("valid default manifest url");
        let platform = format_smolstr!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        Self::new(transport, manifest_url, route_key, platform)
    }
}

impl ReleaseFetcher for HttpReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        current_version: &'a Version,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        Box::pin(async move {
            let profile = HttpProfile::metadata();
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            let response = self
                .transport
                .http()
                .get_with_redirects(
                    &self.route_key,
                    self.manifest_url.clone(),
                    profile,
                    headers,
                    None,
                    cancel,
                )
                .await
                .map_err(map_release_transport_error)?;

            if response.status == StatusCode::NO_CONTENT {
                return Ok(None);
            }
            if response.status != StatusCode::OK {
                return Err(ReleaseFetchError::HttpStatus(response.status.as_u16()));
            }

            let body = response
                .read_bytes_limited(profile.max_body_bytes, cancel)
                .await
                .map_err(map_release_transport_error)?;

            let manifest: ReleaseManifest = serde_json::from_slice(&body).map_err(|err| {
                ReleaseFetchError::InvalidManifest {
                    reason: SmolStr::new(err.to_string()),
                }
            })?;

            if manifest.version <= *current_version {
                return Ok(None);
            }

            let Some(asset) = manifest.asset_for(self.platform.as_str()) else {
                return Err(ReleaseFetchError::UnsupportedPlatform {
                    platform: self.platform.clone(),
                });
            };

            if !matches!(asset.url.scheme(), "http" | "https") {
                return Err(ReleaseFetchError::InvalidManifest {
                    reason: SmolStr::new_static("unsupported asset url scheme"),
                });
            }

            Ok(Some(manifest))
        })
    }
}

fn map_release_transport_error(err: TransportError) -> ReleaseFetchError {
    match err {
        TransportError::Cancelled | TransportError::Closed => ReleaseFetchError::Cancelled,
        TransportError::ResponseBodyTooLarge { .. } => ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new(err.to_string()),
        },
        other => ReleaseFetchError::Transport {
            reason: SmolStr::new(other.to_string()),
        },
    }
}
