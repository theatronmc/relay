use std::{net::SocketAddr, sync::Arc, time::Duration};

use log::{debug, error, info, warn};
use tokio::{net::TcpStream, time::timeout};

use crate::{
    AgentStream, Shared, bedrock,
    contract::{self, ALPN, AgentMessage, CloseReason, PROTOCOL_VERSION, read_frame},
    metrics::SessionOutcome,
    routing::AddressInUse,
    session,
};

/// Budget for the TLS handshake and the first frame, which decides the connection's role.
const OPENING_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn handle(shared: Arc<Shared>, connection: TcpStream, peer: SocketAddr) {
    if let Err(e) = try_handle(shared, connection, peer).await {
        debug!("Agent connection from {peer} ended: {e:#}");
    }
}

async fn try_handle(
    shared: Arc<Shared>,
    connection: TcpStream,
    peer: SocketAddr,
) -> eyre::Result<()> {
    let mut stream = timeout(OPENING_TIMEOUT, shared.tls.acceptor().accept(connection)).await??;
    if stream.get_ref().1.alpn_protocol() != Some(ALPN) {
        return Ok(());
    }
    match timeout(OPENING_TIMEOUT, read_frame(&mut stream)).await? {
        Ok(AgentMessage::Hello { protocol, token }) => {
            hello(shared, stream, peer, protocol, &token).await
        }
        Ok(AgentMessage::Attach { connection_id }) => match shared.table.attach(&connection_id) {
            Some(player) => {
                let _ = player.send(stream);
                Ok(())
            }
            None => refuse(stream, CloseReason::Protocol).await,
        },
        _ => {
            shared.metrics.session(SessionOutcome::Protocol);
            refuse(stream, CloseReason::Protocol).await
        }
    }
}

async fn hello(
    shared: Arc<Shared>,
    stream: AgentStream,
    peer: SocketAddr,
    protocol: u32,
    token: &str,
) -> eyre::Result<()> {
    if !shared.table.allow_hello(peer.ip()) {
        warn!("Agent {peer} is sending hellos too fast");
        shared.metrics.session(SessionOutcome::RateLimited);
        return Ok(());
    }
    if protocol != PROTOCOL_VERSION {
        shared.metrics.session(SessionOutcome::Protocol);
        return refuse(stream, CloseReason::Protocol).await;
    }
    let Some(grant) = shared.verify(token) else {
        shared.metrics.session(SessionOutcome::BadToken);
        return refuse(stream, CloseReason::BadToken).await;
    };
    let routing = match shared.table.register(&grant) {
        Ok(routing) => routing,
        Err(held) => {
            let what = match held {
                AddressInUse::Address => grant.address.clone(),
                AddressInUse::BedrockPort(port) => format!("Bedrock port {port}"),
            };
            error!(
                "Agent {peer} for server {} asked for {what}, which another server holds",
                grant.sub
            );
            shared.metrics.session(SessionOutcome::AddressInUse);
            return refuse(stream, CloseReason::AddressInUse).await;
        }
    };
    if let Some(port) = grant.bedrock_port
        && routing.bedrock_port() != Some(port)
        && let Some(bound) = bedrock::Port::open(&shared, port, &grant).await
    {
        routing.hold_bedrock(bound);
    }
    shared.metrics.session(SessionOutcome::Ready);
    info!(
        "Agent {peer} routes {} for server {}",
        grant.address, grant.sub
    );
    session::run(&shared, stream, routing, grant).await
}

async fn refuse(mut stream: AgentStream, reason: CloseReason) -> eyre::Result<()> {
    Ok(contract::close(&mut stream, Some(reason)).await?)
}
