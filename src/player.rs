use std::{
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use log::{Level, debug, log};
use tokio::{
    io::{AsyncRead, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::timeout,
};

use crate::{
    AgentStream, Shared,
    admission::Ticket,
    contract::{self, INCOMING_TIMEOUT, Transport, WRITE_TIMEOUT},
    metrics::{Direction, Refusal},
    netty::{self, Handshake, ReadError},
    responses,
    routing::RoutingTable,
    shaping,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A refused client gets this long to read the answer; a silent one must not hold a socket.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HANDSHAKE_BYTES: usize = 512;

pub async fn handle(shared: Arc<Shared>, connection: TcpStream, peer: SocketAddr, ticket: Ticket) {
    if let Err(e) = try_handle(&shared, connection, peer, ticket).await {
        debug!("Minecraft connection from {peer} ended: {e:#}");
    }
}

/// `ticket` holds the connection's pending place until it is handed to an agent.
async fn try_handle(
    shared: &Shared,
    mut player: TcpStream,
    peer: SocketAddr,
    ticket: Ticket,
) -> eyre::Result<()> {
    let mut recorder = Recorder {
        inner: &mut player,
        seen: Vec::new(),
    };
    let packet = timeout(
        HANDSHAKE_TIMEOUT,
        netty::read_packet(&mut recorder, MAX_HANDSHAKE_BYTES),
    )
    .await?;
    let handshake_bytes = recorder.seen;
    if let Err(ReadError::LegacyServerListPing) = packet {
        debug!("player {peer} legacy_ping");
        timeout(REFUSAL_TIMEOUT, player.write_all(&responses::legacy_ping())).await??;
        return Ok(());
    }
    let handshake = Handshake::new(&packet?)?;
    let intent = handshake.next_state;
    let address = handshake.normalized_address().unwrap_or_default();
    let routed = if shared.table.allow_connection(peer.ip()) {
        shared
            .table
            .request(&address, peer, intent.is_login(), Transport::Java)
    } else {
        Err(Refusal::RateLimited)
    };
    let routed = match routed {
        Ok(request) => {
            let _forget = Forget(&shared.table, &request.connection_id);
            match timeout(INCOMING_TIMEOUT, request.agent).await {
                Ok(Ok(agent)) => Ok((agent, request.address, request.slot)),
                Ok(Err(_)) => Err(Refusal::Offline),
                Err(_) => Err(Refusal::AttachTimeout),
            }
        }
        Err(refusal) => Err(refusal),
    };
    let outcome = routed
        .as_ref()
        .map_or_else(|refusal| refusal.label(), |_| "routed");
    // A client over the rate limit is not looked up, and a flood of them must not fill the log.
    let level = if matches!(routed, Err(Refusal::RateLimited)) {
        Level::Debug
    } else {
        Level::Info
    };
    log!(
        level,
        "player {peer} address={address} intent={} {outcome}",
        intent.label()
    );
    match routed {
        Err(refusal) => {
            shared.metrics.refused(refusal);
            timeout(REFUSAL_TIMEOUT, responses::refuse(player, intent, refusal)).await?
        }
        Ok((mut agent, target, _slot)) => {
            // Another accept may have evicted this connection a moment ago; its task is ending.
            if !ticket.claim() {
                return Ok(());
            }
            timeout(WRITE_TIMEOUT, async {
                agent.write_all(&handshake_bytes).await?;
                agent.flush().await
            })
            .await??;
            pipe(shared, player, agent, &target.bucket).await;
            Ok(())
        }
    }
}

async fn pipe(shared: &Shared, player: TcpStream, agent: AgentStream, bucket: &shaping::Bucket) {
    let (mut from_player, mut to_player) = player.into_split();
    let (mut from_agent, mut to_agent) = tokio::io::split(agent);
    tokio::select! {
        _ = shaping::copy(&mut from_player, &mut to_agent, bucket, shared.metrics.bytes(Direction::PlayerToAgent)) => {}
        _ = shaping::copy(&mut from_agent, &mut to_player, bucket, shared.metrics.bytes(Direction::AgentToPlayer)) => {}
    }
    let _ = contract::shutdown(&mut to_agent).await;
    let _ = to_player.shutdown().await;
}

/// Forgets a connection id however the wait for its attach ends, eviction included; after an
/// attach the id is already gone.
struct Forget<'a>(&'a RoutingTable, &'a str);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0.forget(self.1);
    }
}

/// Keeps every byte read through it, so the agent receives the handshake exactly as sent.
struct Recorder<'a> {
    inner: &'a mut TcpStream,
    seen: Vec<u8>,
}

impl AsyncRead for Recorder<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        let poll = Pin::new(&mut *this.inner).poll_read(cx, buf);
        this.seen.extend_from_slice(&buf.filled()[before..]);
        poll
    }
}
