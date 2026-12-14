//! Theatron relay: routes Minecraft players by handshake hostname to the launcher agent that
//! holds the Public Address.

pub mod config;
pub mod contract;
pub mod token;

mod admission;
mod agent;
mod bedrock;
mod hostname;
mod metrics;
mod netty;
mod player;
mod responses;
mod routing;
mod session;
mod shaping;
mod signing_keys;
mod tls;

use std::{future::Future, net::SocketAddr, sync::Arc};

use axum::{Router, routing::get};
use eyre::Context;
use log::{debug, error, info};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    admission::{Admission, Ticket},
    config::Config,
    metrics::{Dropped, KeyReload, Listener, Metrics},
    routing::RoutingTable,
    signing_keys::SigningKeys,
    tls::Tls,
    token::Grant,
};

type AgentStream = tokio_rustls::server::TlsStream<TcpStream>;

struct Shared {
    config: Config,
    table: Arc<RoutingTable>,
    signing_keys: SigningKeys,
    tls: Tls,
    metrics: Metrics,
    shutdown: CancellationToken,
    tasks: TaskTracker,
    minecraft_pending: Arc<Admission>,
    agent_pending: Arc<Admission>,
}

impl Shared {
    /// A valid token whose Bedrock port lies outside the range this relay binds is still refused:
    /// the engine and the relay disagree, and binding it would take a port the operator never
    /// opened for players.
    fn verify(&self, token: &str) -> Option<Grant> {
        let range = self.config.listen.bedrock_ports;
        self.signing_keys
            .verify(token)
            .filter(|grant| grant.bedrock_port.is_none_or(|port| range.contains(port)))
    }
}

/// A running relay. `drain` is what `SIGTERM` does; `finished` resolves when it may exit.
pub struct Relay {
    pub minecraft_addr: SocketAddr,
    pub agent_addr: SocketAddr,
    pub ops_addr: SocketAddr,
    shared: Arc<Shared>,
    ops: JoinHandle<()>,
}

impl Relay {
    pub async fn start(config: Config) -> eyre::Result<Self> {
        let signing_keys = SigningKeys::load(config.token.clone())?;
        let tls = Tls::load(config.tls.clone())?;
        let minecraft = bind(config.listen.minecraft).await?;
        let agent = bind(config.listen.agent).await?;
        let ops = bind(config.listen.ops).await?;
        let (minecraft_addr, agent_addr, ops_addr) = (
            minecraft.local_addr()?,
            agent.local_addr()?,
            ops.local_addr()?,
        );
        let limits = &config.limits;
        let shared = Arc::new(Shared {
            table: Arc::new(RoutingTable::new(limits)),
            minecraft_pending: Admission::new(
                limits.minecraft_pending_per_ip,
                limits.minecraft_pending,
            ),
            agent_pending: Admission::new(limits.agent_pending_per_ip, limits.agent_pending),
            config,
            signing_keys,
            tls,
            metrics: Metrics::default(),
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        let tasks = &shared.tasks;
        tasks.spawn(accept(
            shared.clone(),
            minecraft,
            (Listener::Minecraft, shared.minecraft_pending.clone()),
            player::handle,
        ));
        tasks.spawn(accept(
            shared.clone(),
            agent,
            (Listener::Agent, shared.agent_pending.clone()),
            agent::handle,
        ));
        let ops = tokio::spawn(serve_ops(shared.clone(), ops));
        info!("Listening: minecraft={minecraft_addr} agent={agent_addr} ops={ops_addr}");
        Ok(Self {
            minecraft_addr,
            agent_addr,
            ops_addr,
            shared,
            ops,
        })
    }

    pub fn reload_certificate(&self) -> eyre::Result<()> {
        self.shared.tls.reload()
    }

    /// Re-reads every `token.public_keys` file; on any error the previous keys stay trusted.
    /// Returns how many keys are trusted now. Ready sessions meet the new set at their next renew.
    pub fn reload_signing_keys(&self) -> eyre::Result<usize> {
        let shared = &self.shared;
        let reloaded = shared.signing_keys.reload();
        shared.metrics.signing_key_reload(if reloaded.is_ok() {
            KeyReload::Ok
        } else {
            KeyReload::Failed
        });
        reloaded.map(|()| shared.signing_keys.count())
    }

    /// Stops accepting and tells every agent `closed{draining}`.
    pub fn drain(&self) {
        self.shared.shutdown.cancel();
    }

    /// Waits for a drain, then for open connections until the drain deadline.
    pub async fn finished(self) {
        self.shared.shutdown.cancelled().await;
        self.shared.tasks.close();
        let deadline = self.shared.config.drain_deadline();
        if tokio::time::timeout(deadline, self.shared.tasks.wait())
            .await
            .is_err()
        {
            info!("Drain deadline reached with connections still open");
        }
        self.ops.abort();
    }
}

async fn bind(addr: SocketAddr) -> eyre::Result<TcpListener> {
    TcpListener::bind(addr)
        .await
        .wrap_err_with(|| format!("binding {addr}"))
}

/// Out of file descriptors, `accept` fails at once; retrying without a pause spins and floods the log.
const ACCEPT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(100);

/// A connection refused by `admission` is closed without a byte, since answering it would hold it;
/// an evicted one is closed wherever it was, possibly partway through the relay's answer.
async fn accept<F, Fut>(
    shared: Arc<Shared>,
    listener: TcpListener,
    (kind, admission): (Listener, Arc<Admission>),
    handle: F,
) where
    F: Fn(Arc<Shared>, TcpStream, SocketAddr, Ticket) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    loop {
        tokio::select! {
            () = shared.shutdown.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok((connection, peer)) => {
                    let Some(admitted) = admission.admit(peer.ip()) else {
                        debug!("{} connection from {peer} dropped: per-IP pending cap", kind.label());
                        shared.metrics.dropped(kind, Dropped::PerIp);
                        continue;
                    };
                    if admitted.evicted {
                        shared.metrics.dropped(kind, Dropped::Evicted);
                    }
                    let eviction = admitted.ticket.eviction();
                    let handling = handle(shared.clone(), connection, peer, admitted.ticket);
                    shared.tasks.spawn(async move {
                        tokio::select! {
                            () = eviction.cancelled() => {
                                debug!("{} connection from {peer} evicted", kind.label());
                            }
                            () = handling => {}
                        }
                    });
                }
                Err(e) => {
                    error!("Error accepting a connection: {e}");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                }
            },
        }
    }
}

async fn serve_ops(shared: Arc<Shared>, listener: TcpListener) {
    let app = Router::new().route("/healthz", get(async || "ok")).route(
        "/metrics",
        get(async move || {
            let table = &shared.table;
            shared.metrics.render(
                table.active_addresses(),
                table.active_players(),
                shared.signing_keys.count(),
                [shared.minecraft_pending.held(), shared.agent_pending.held()],
            )
        }),
    );
    if let Err(e) = axum::serve(listener, app).await {
        error!("Ops endpoint stopped: {e}");
    }
}
