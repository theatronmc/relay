use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use eyre::Context;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use parking_lot::RwLock;
use serde::Deserialize;

use crate::config;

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
            .map(|pem| DecodingKey::from_rsa_pem(pem.as_ref()))
            .collect::<Result<_, _>>()?;
        Ok(Self::with_keys(keys, issuer))
    }

    fn with_keys(keys: Vec<DecodingKey>, issuer: &str) -> Self {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = 0;
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[TOKEN_AUDIENCE]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        Self { keys, validation }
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

/// The configured engine keys; `reload` re-reads every file and swaps the whole set, or keeps the
/// previous one if any file fails.
pub(crate) struct TrustedKeys {
    paths: config::Token,
    current: RwLock<Arc<TokenVerifier>>,
}

impl TrustedKeys {
    pub fn load(paths: config::Token) -> eyre::Result<Self> {
        let current = RwLock::new(verifier(&paths)?);
        Ok(Self { paths, current })
    }

    pub fn reload(&self) -> eyre::Result<()> {
        *self.current.write() = verifier(&self.paths)?;
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.current.read().keys.len()
    }

    pub fn verify(&self, token: &str) -> Option<Grant> {
        let verifier = self.current.read().clone();
        verifier.verify(token)
    }
}

fn verifier(paths: &config::Token) -> eyre::Result<Arc<TokenVerifier>> {
    let keys = paths
        .public_keys
        .iter()
        .map(|path| {
            let pem =
                std::fs::read(path).wrap_err_with(|| format!("reading {}", path.display()))?;
            DecodingKey::from_rsa_pem(&pem).wrap_err_with(|| format!("parsing {}", path.display()))
        })
        .collect::<eyre::Result<_>>()?;
    Ok(Arc::new(TokenVerifier::with_keys(keys, &paths.issuer)))
}
