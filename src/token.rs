use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;

pub const TOKEN_TYPE: &str = "public-address";
pub const TOKEN_AUDIENCE: &str = "theatron-relay";

/// What a verified token lets an agent do: route `address` for server `sub` until `expires_at`,
/// and Bedrock players on `bedrock_port` while it is present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub sub: String,
    pub address: String,
    pub expires_at: u64,
    pub bedrock_port: Option<u16>,
}

impl Grant {
    pub fn expires_at_rfc3339(&self) -> String {
        timestamp(self.expires_at)
            .expect("verify refuses an exp it cannot format")
            .to_string()
    }

    pub fn deadline(&self) -> tokio::time::Instant {
        let remaining = self
            .expiry()
            .duration_since(SystemTime::now())
            .unwrap_or_default();
        tokio::time::Instant::now() + remaining
    }

    fn expiry(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.expires_at)
    }
}

fn timestamp(seconds: u64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_second(i64::try_from(seconds).ok()?).ok()
}

#[derive(Deserialize)]
struct Claims {
    #[serde(rename = "type")]
    kind: String,
    sub: String,
    address: String,
    exp: u64,
    #[serde(rename = "bedrockPort", default)]
    bedrock_port: Option<u16>,
}

pub struct TokenVerifier {
    key: DecodingKey,
    validation: Validation,
}

impl TokenVerifier {
    pub fn new(public_key_pem: &[u8], issuer: &str) -> eyre::Result<Self> {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = 0;
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[TOKEN_AUDIENCE]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        Ok(Self {
            key: DecodingKey::from_rsa_pem(public_key_pem)?,
            validation,
        })
    }

    pub fn verify(&self, token: &str) -> Option<Grant> {
        let claims = jsonwebtoken::decode::<Claims>(token, &self.key, &self.validation)
            .ok()?
            .claims;
        (claims.kind == TOKEN_TYPE
            && !claims.sub.is_empty()
            && !claims.address.is_empty()
            && timestamp(claims.exp).is_some())
        .then(|| Grant {
            sub: claims.sub,
            address: claims.address.to_lowercase(),
            expires_at: claims.exp,
            bedrock_port: claims.bedrock_port,
        })
    }
}
