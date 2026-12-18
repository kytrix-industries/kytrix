use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use kytrix_model::error::KytrixError;
use p256::{
    ecdsa::{Signature, SigningKey, signature::Signer},
    elliptic_curve::Generate,
};
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use zeroize::Zeroizing;

pub const B64URL_32_LEN: usize = 43;

#[derive(Serialize)]
struct ThumbprintJwk<'a> {
    crv: &'static str,
    kty: &'static str,
    x: &'a str,
    y: &'a str,
}

#[derive(Serialize)]
struct DpopJwk<'a> {
    kty: &'static str,
    crv: &'static str,
    x: &'a str,
    y: &'a str,
}

#[derive(Serialize)]
struct DpopHeader<'a> {
    typ: &'static str,
    alg: &'static str,
    jwk: DpopJwk<'a>,
}

#[derive(Serialize)]
struct DpopClaims<'a> {
    jti: &'a str,
    htm: &'a str,
    htu: &'a str,
    iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ath: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
}

#[derive(Clone)]
pub struct DpopKey {
    signing_key: SigningKey,
    jwk_x: SmolStr,
    jwk_y: SmolStr,
    thumbprint: SmolStr,
}

impl DpopKey {
    pub fn generate() -> Self {
        Self::from_signing_key(SigningKey::generate())
    }

    pub fn from_scalar_b64(encoded: &str) -> Result<Self, KytrixError> {
        if encoded.len() != B64URL_32_LEN {
            return Err(KytrixError::Authentication);
        }
        let decoded = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|_| KytrixError::Authentication)?,
        );
        let raw: Zeroizing<[u8; 32]> = Zeroizing::new(
            decoded
                .as_slice()
                .try_into()
                .expect("43 base64url chars decode to 32 bytes"),
        );
        let signing_key =
            SigningKey::from_bytes(&(*raw).into()).map_err(|_| KytrixError::Authentication)?;
        Ok(Self::from_signing_key(signing_key))
    }

    fn from_signing_key(signing_key: SigningKey) -> Self {
        let sec1 = signing_key.verifying_key().to_sec1_point(false);
        let bytes = sec1.as_bytes();
        let jwk_x = SmolStr::new(URL_SAFE_NO_PAD.encode(&bytes[1..33]));
        let jwk_y = SmolStr::new(URL_SAFE_NO_PAD.encode(&bytes[33..65]));
        let thumbprint = compute_thumbprint(jwk_x.as_str(), jwk_y.as_str());
        Self {
            signing_key,
            jwk_x,
            jwk_y,
            thumbprint,
        }
    }

    pub fn export_scalar_b64(&self) -> Zeroizing<String> {
        let raw = Zeroizing::new(self.signing_key.to_bytes());
        Zeroizing::new(URL_SAFE_NO_PAD.encode(raw.as_slice()))
    }

    pub fn jwk_x(&self) -> &str {
        self.jwk_x.as_str()
    }

    pub fn jwk_y(&self) -> &str {
        self.jwk_y.as_str()
    }

    pub fn thumbprint(&self) -> &str {
        self.thumbprint.as_str()
    }

    pub fn sign_proof(
        &self,
        htm: &str,
        htu: &str,
        access_token: Option<&str>,
        nonce: Option<&str>,
        now_secs: i64,
    ) -> String {
        let header = DpopHeader {
            typ: "dpop+jwt",
            alg: "ES256",
            jwk: DpopJwk {
                kty: "EC",
                crv: "P-256",
                x: self.jwk_x.as_str(),
                y: self.jwk_y.as_str(),
            },
        };
        let header_json = serde_json::to_vec(&header).expect("valid dpop header json");
        let header_b64 = URL_SAFE_NO_PAD.encode(header_json);

        let jti = random_b64url_32();
        let ath_value =
            access_token.map(|tok| URL_SAFE_NO_PAD.encode(Sha256::digest(tok.as_bytes())));
        let claims = DpopClaims {
            jti: jti.as_str(),
            htm,
            htu,
            iat: now_secs,
            ath: ath_value.as_deref(),
            nonce,
        };
        let claims_json = serde_json::to_vec(&claims).expect("valid dpop claims json");
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json);

        let signing_input = format!("{header_b64}.{claims_b64}");
        let signature: Signature = self.signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes().as_slice());
        format!("{signing_input}.{sig_b64}")
    }
}

impl PartialEq for DpopKey {
    fn eq(&self, other: &Self) -> bool {
        self.thumbprint == other.thumbprint
    }
}

impl Eq for DpopKey {}

impl fmt::Debug for DpopKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DpopKey")
            .field("thumbprint", &self.thumbprint)
            .finish()
    }
}

fn compute_thumbprint(x: &str, y: &str) -> SmolStr {
    let canonical = ThumbprintJwk {
        crv: "P-256",
        kty: "EC",
        x,
        y,
    };
    let json = serde_json::to_vec(&canonical).expect("valid thumbprint json");
    SmolStr::new(URL_SAFE_NO_PAD.encode(Sha256::digest(json)))
}

pub struct PkceChallenge {
    pub code_verifier: Zeroizing<String>,
    pub code_challenge: SmolStr,
    pub state: SmolStr,
}

impl PkceChallenge {
    pub fn generate() -> Self {
        let code_verifier = Zeroizing::new(random_b64url_32());
        let code_challenge =
            SmolStr::new(URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes())));
        let state = SmolStr::new(random_b64url_32());
        Self {
            code_verifier,
            code_challenge,
            state,
        }
    }
}

impl fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("code_verifier", &"<redacted>")
            .field("code_challenge", &self.code_challenge)
            .field("state", &self.state)
            .finish()
    }
}

pub(crate) fn random_b64url_32() -> String {
    let mut bytes = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(bytes.as_mut());
    URL_SAFE_NO_PAD.encode(bytes.as_slice())
}

pub(crate) fn is_canonical_b64url_32(value: &str) -> bool {
    if value.len() != B64URL_32_LEN {
        return false;
    }
    let Ok(decoded) = URL_SAFE_NO_PAD.decode(value) else {
        return false;
    };
    decoded.len() == 32 && URL_SAFE_NO_PAD.encode(&decoded) == value
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
