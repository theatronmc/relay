use std::sync::Arc;

use eyre::Context;
use parking_lot::RwLock;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        version::TLS13,
    },
};

use crate::{config, contract::ALPN};

/// The agent listener's TLS setup; `reload` swaps the certificate for new connections only.
pub struct Tls {
    paths: config::Tls,
    current: RwLock<Arc<ServerConfig>>,
}

impl Tls {
    pub fn load(paths: config::Tls) -> eyre::Result<Self> {
        let current = RwLock::new(server_config(&paths)?);
        Ok(Self { paths, current })
    }

    pub fn reload(&self) -> eyre::Result<()> {
        *self.current.write() = server_config(&self.paths)?;
        Ok(())
    }

    pub fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(self.current.read().clone())
    }
}

fn server_config(paths: &config::Tls) -> eyre::Result<Arc<ServerConfig>> {
    let certs = CertificateDer::pem_file_iter(&paths.cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .wrap_err_with(|| format!("reading {}", paths.cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(&paths.key)
        .wrap_err_with(|| format!("reading {}", paths.key.display()))?;
    let mut config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&TLS13])?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(Arc::new(config))
}
