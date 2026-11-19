//! Agent ↔ relay protocol v1, as published by the Theatron core's Public Address contract.

use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const ALPN: &[u8] = b"theatron-relay/1";
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024;
/// On a Bedrock attach each datagram is a 2-byte big-endian length, then its bytes, both ways.
pub const MAX_DATAGRAM_BYTES: usize = 1500;
pub const PING_INTERVAL: Duration = Duration::from_secs(15);
pub const DEAD_AFTER: Duration = Duration::from_secs(45);
pub const INCOMING_TIMEOUT: Duration = Duration::from_secs(10);
/// An agent that stops reading must not stall its session's timers.
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AgentMessage {
    Hello { protocol: u32, token: String },
    Renew { token: String },
    Ping,
    Pong,
    Attach { connection_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RelayMessage {
    Ready {
        address: String,
        expires_at: String,
    },
    Renewed {
        expires_at: String,
    },
    Incoming {
        connection_id: String,
        client_address: String,
        client_port: u16,
        /// Absent means Java; `bedrock` carries framed datagrams.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<Transport>,
    },
    Closed {
        reason: CloseReason,
    },
    Ping,
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Java,
    Bedrock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    Expired,
    TakenOver,
    AddressInUse,
    BadToken,
    Draining,
    Protocol,
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("frame of {0} bytes is over the limit")]
    Oversized(usize),
    #[error("invalid control message: {0}")]
    Invalid(#[from] serde_json::Error),
}

/// Reads exactly one frame, so the bytes that follow it stay unread on the stream.
pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<T, FrameError> {
    let len = reader.read_u32().await? as usize;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::Oversized(len));
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

/// Frames one datagram for a Bedrock attach; `None` when it is over `MAX_DATAGRAM_BYTES`.
pub fn encode_datagram(datagram: &[u8]) -> Option<Vec<u8>> {
    let len = u16::try_from(datagram.len())
        .ok()
        .filter(|&len| usize::from(len) <= MAX_DATAGRAM_BYTES)?;
    let mut frame = Vec::with_capacity(2 + datagram.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(datagram);
    Some(frame)
}

/// Reads one framed datagram; a length over `MAX_DATAGRAM_BYTES` is `Oversized`.
pub async fn read_datagram(reader: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, FrameError> {
    let len = usize::from(reader.read_u16().await?);
    if len > MAX_DATAGRAM_BYTES {
        return Err(FrameError::Oversized(len));
    }
    let mut datagram = vec![0; len];
    reader.read_exact(&mut datagram).await?;
    Ok(datagram)
}

/// Tells the agent why, when there is a reason to give, then ends the connection.
pub async fn close(
    writer: &mut (impl AsyncWrite + Unpin),
    reason: Option<CloseReason>,
) -> std::io::Result<()> {
    if let Some(reason) = reason {
        write_frame(writer, &RelayMessage::Closed { reason }).await?;
    }
    shutdown(writer).await
}

/// Ends the write side. Over TLS that sends a close message, which a peer that stopped reading
/// would otherwise hold back forever.
pub async fn shutdown(writer: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
    tokio::time::timeout(WRITE_TIMEOUT, writer.shutdown())
        .await
        .map_err(|_| std::io::ErrorKind::TimedOut)?
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(message)?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&frame).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| std::io::ErrorKind::TimedOut)?
}
