use config::secret::{SecretKey, SecretStore};
use http::{HeaderMap, HeaderName, HeaderValue};
use market_model::{error::MarketError, venue::VenueId};
use smol_str::SmolStr;
use zeroize::Zeroizing;

pub const LONGBRIDGE_SECRET_VENUE: &str = "longbridge";
pub const SLOT_APP_KEY: &str = "app_key";
pub const SLOT_APP_SECRET: &str = "app_secret";
pub const SLOT_ACCESS_TOKEN: &str = "access_token";

const HEADER_ACCEPT_LANGUAGE: HeaderName = HeaderName::from_static("accept-language");
const HEADER_DC_REGION: HeaderName = HeaderName::from_static("x-dc-region");

pub fn app_key_secret_key() -> SecretKey {
    SecretKey::VenueCredential {
        venue: SmolStr::new_static(LONGBRIDGE_SECRET_VENUE),
        slot: SmolStr::new_static(SLOT_APP_KEY),
    }
}

pub fn app_secret_secret_key() -> SecretKey {
    SecretKey::VenueCredential {
        venue: SmolStr::new_static(LONGBRIDGE_SECRET_VENUE),
        slot: SmolStr::new_static(SLOT_APP_SECRET),
    }
}

pub fn access_token_secret_key() -> SecretKey {
    SecretKey::VenueCredential {
        venue: SmolStr::new_static(LONGBRIDGE_SECRET_VENUE),
        slot: SmolStr::new_static(SLOT_ACCESS_TOKEN),
    }
}

pub struct LongbridgeCredentials {
    pub app_key: Zeroizing<String>,
    pub app_secret: Zeroizing<String>,
    pub access_token: Zeroizing<String>,
}

impl LongbridgeCredentials {
    pub fn dc_region(&self) -> &'static str {
        if self.app_key.starts_with("us_")
            || self.app_secret.starts_with("us_")
            || self.access_token.starts_with("us_")
        {
            "us"
        } else {
            "ap"
        }
    }

    pub fn base_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::with_capacity(6);
        headers.insert(HEADER_ACCEPT_LANGUAGE, HeaderValue::from_static("en"));
        headers.insert(HEADER_DC_REGION, HeaderValue::from_static(self.dc_region()));
        headers
    }
}

pub async fn load_credentials(
    secrets: &dyn SecretStore,
) -> Result<LongbridgeCredentials, MarketError> {
    let app_key = read_required_secret(secrets, &app_key_secret_key()).await?;
    let app_secret = read_required_secret(secrets, &app_secret_secret_key()).await?;
    let access_token = read_required_secret(secrets, &access_token_secret_key()).await?;
    Ok(LongbridgeCredentials {
        app_key,
        app_secret,
        access_token,
    })
}

async fn read_required_secret(
    secrets: &dyn SecretStore,
    key: &SecretKey,
) -> Result<Zeroizing<String>, MarketError> {
    let value = secrets
        .get(key)
        .await
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Longbridge))?;
    match value {
        Some(secret) if !secret.trim().is_empty() => Ok(secret),
        _ => Err(MarketError::CredentialsRequired(VenueId::Longbridge)),
    }
}
