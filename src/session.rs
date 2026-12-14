use std::num::NonZeroU32;

use governor::{Quota, RateLimiter};
use log::info;
use tokio::{
    sync::mpsc,
    time::{Instant, interval_at, sleep_until},
};
use tokio_util::task::AbortOnDropHandle;

use crate::{
    AgentStream, Shared,
    contract::{
        self, AgentMessage, CloseReason, DEAD_AFTER, FrameError, PING_INTERVAL, RelayMessage,
        Transport, read_frame, write_frame,
    },
    routing::{RoutingHandle, SessionEvent},
    token::Grant,
};

/// A renew costs a signature check, so past this pace an agent's frames wait unread and a flood only
/// slows that agent down. Far above a launcher's liveness traffic and renewals.
const CONTROL_FRAMES_PER_MINUTE: NonZeroU32 = NonZeroU32::new(120).unwrap();
const CONTROL_FRAME_BURST: NonZeroU32 = NonZeroU32::new(20).unwrap();

/// Serves one control connection until it ends; dropping `routing` then removes the route.
pub async fn run(
    shared: &Shared,
    stream: AgentStream,
    mut routing: RoutingHandle,
    mut grant: Grant,
) -> eyre::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let ready = RelayMessage::Ready {
        address: grant.address.clone(),
        expires_at: grant.expires_at_rfc3339(),
    };
    write_frame(&mut writer, &ready).await?;

    let (frames_tx, mut frames) = mpsc::channel(8);
    let pace = RateLimiter::direct(
        Quota::per_minute(CONTROL_FRAMES_PER_MINUTE).allow_burst(CONTROL_FRAME_BURST),
    );
    let _reading = AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            pace.until_ready().await;
            let frame = read_frame::<AgentMessage>(&mut reader).await;
            let failed = frame.is_err();
            if frames_tx.send(frame).await.is_err() || failed {
                break;
            }
        }
    }));

    let mut ping = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut last_heard = Instant::now();
    let mut expiry = grant.deadline();
    let reason = loop {
        tokio::select! {
            frame = frames.recv() => {
                last_heard = Instant::now();
                match frame {
                    None | Some(Err(FrameError::Io(_))) => break None,
                    Some(Ok(AgentMessage::Ping)) => write_frame(&mut writer, &RelayMessage::Pong).await?,
                    Some(Ok(AgentMessage::Pong)) => {}
                    // A changed Bedrock port needs a new bind, which only a hello does: the agent
                    // reconnects with one.
                    Some(Ok(AgentMessage::Renew { token })) => match shared.verify(&token) {
                        Some(renewed) if renewed.sub == grant.sub
                            && renewed.address == grant.address
                            && renewed.bedrock_port == grant.bedrock_port => {
                            grant = renewed;
                            expiry = grant.deadline();
                            let expires_at = grant.expires_at_rfc3339();
                            write_frame(&mut writer, &RelayMessage::Renewed { expires_at }).await?;
                        }
                        _ => break Some(CloseReason::BadToken),
                    },
                    Some(_) => break Some(CloseReason::Protocol),
                }
            }
            Some(event) = routing.next() => match event {
                SessionEvent::Incoming { connection_id, client, transport } => {
                    let incoming = RelayMessage::Incoming {
                        connection_id,
                        client_address: client.ip().to_canonical().to_string(),
                        client_port: client.port(),
                        // Java stays implicit, as launchers before Bedrock expect.
                        transport: (transport == Transport::Bedrock).then_some(transport),
                    };
                    write_frame(&mut writer, &incoming).await?;
                }
                SessionEvent::TakenOver => break Some(CloseReason::TakenOver),
            },
            _ = ping.tick() => write_frame(&mut writer, &RelayMessage::Ping).await?,
            () = sleep_until(last_heard + DEAD_AFTER) => break None,
            () = sleep_until(expiry) => break Some(CloseReason::Expired),
            () = shared.shutdown.cancelled() => break Some(CloseReason::Draining),
        }
    };
    drop(routing);
    match reason {
        Some(reason) => info!("Agent session for {} closed: {reason:?}", grant.address),
        None => info!("Agent session for {} lost its connection", grant.address),
    }
    Ok(contract::close(&mut writer, reason).await?)
}
