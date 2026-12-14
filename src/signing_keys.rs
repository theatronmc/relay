use std::sync::Arc;

use eyre::Context;
use parking_lot::RwLock;

use crate::{
    config,
    token::{self, Grant, TokenVerifier},
};

/// The engine keys a token may be signed with; `reload` re-reads every file and swaps the whole
/// set, or keeps the previous one if any file fails.
pub struct SigningKeys {
    paths: config::Token,
    current: RwLock<Arc<TokenVerifier>>,
}

impl SigningKeys {
    pub fn load(paths: config::Token) -> eyre::Result<Self> {
        let current = RwLock::new(verifier(&paths)?);
        Ok(Self { paths, current })
    }

    pub fn reload(&self) -> eyre::Result<()> {
        *self.current.write() = verifier(&self.paths)?;
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.current.read().key_count()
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
            std::fs::read(path)
                .map_err(eyre::Report::from)
                .and_then(|pem| token::public_key(&pem))
                .wrap_err_with(|| format!("reading {}", path.display()))
        })
        .collect::<eyre::Result<_>>()?;
    Ok(Arc::new(TokenVerifier::with_keys(keys, &paths.issuer)))
}
