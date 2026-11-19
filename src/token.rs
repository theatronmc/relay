use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eyre::bail;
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

/// Accepts a token signed with any of its keys.
pub struct TokenVerifier {
    keys: Vec<DecodingKey>,
    validation: Validation,
}

impl TokenVerifier {
    pub fn new(public_key_pems: &[impl AsRef<[u8]>], issuer: &str) -> eyre::Result<Self> {
        let keys = public_key_pems
            .iter()
            .map(|pem| public_key(pem.as_ref()))
            .collect::<eyre::Result<_>>()?;
        Ok(Self::with_keys(keys, issuer))
    }

    pub(crate) fn with_keys(keys: Vec<DecodingKey>, issuer: &str) -> Self {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = 0;
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[TOKEN_AUDIENCE]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        Self { keys, validation }
    }

    pub(crate) fn key_count(&self) -> usize {
        self.keys.len()
    }

    pub fn verify(&self, token: &str) -> Option<Grant> {
        let claims = self
            .keys
            .iter()
            .find_map(|key| jsonwebtoken::decode::<Claims>(token, key, &self.validation).ok())?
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

/// Parses a PEM file holding exactly one RSA public key. `from_rsa_pem` alone would also take a
/// private key or the first of several blocks, and a key read that way verifies nothing.
pub(crate) fn public_key(pem: &[u8]) -> eyre::Result<DecodingKey> {
    let Ok(text) = std::str::from_utf8(pem) else {
        bail!("not a PEM file");
    };
    let mut labels = text.lines().filter_map(|line| {
        line.trim()
            .strip_prefix("-----BEGIN ")?
            .strip_suffix("-----")
    });
    match (labels.next(), labels.next()) {
        (Some("PUBLIC KEY" | "RSA PUBLIC KEY"), None) => Ok(DecodingKey::from_rsa_pem(pem)?),
        (Some(_), Some(_)) => bail!("more than one PEM block; each file holds one public key"),
        (Some(label), None) => bail!("expected a PUBLIC KEY, found {label}"),
        (None, _) => bail!("no PEM block"),
    }
}
