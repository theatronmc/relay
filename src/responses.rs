use eyre::{Context, bail};
use log::debug;
use tokio::{io::AsyncWriteExt, net::TcpStream};

use crate::{
    metrics::Refusal,
    netty::{self, HandshakeType, read_packet},
};

const OFFLINE_STATUS: &str = "This Theatron server is offline";
const OFFLINE_LOGIN: &str = "This Theatron server isn't online right now.";
const RATE_LIMITED_STATUS: &str = "Too many connections from your network. Try again in a minute.";
const RATE_LIMITED_LOGIN: &str = "You're connecting too fast. Wait a minute, then try again.";
const FULL: &str = "This Theatron server is full.";

const LEGACY_PING_TEXT: &str =
    "§1\u{0}99\u{0}Theatron\u{0}Theatron needs Minecraft 1.7 or later.\u{0}0\u{0}0";

const MAX_LOGIN_START_BYTES: usize = 128;
const MAX_STATUS_REQUEST_BYTES: usize = 1;
const MAX_PING_BYTES: usize = 9;

fn texts(refusal: Refusal) -> (&'static str, &'static str) {
    match refusal {
        Refusal::Offline | Refusal::AttachTimeout => (OFFLINE_STATUS, OFFLINE_LOGIN),
        Refusal::RateLimited => (RATE_LIMITED_STATUS, RATE_LIMITED_LOGIN),
        Refusal::Full => (FULL, FULL),
    }
}

/// Answers a client the relay will not route: a disconnect on login, a server-list entry on status.
pub async fn refuse(
    mut connection: TcpStream,
    intent: HandshakeType,
    refusal: Refusal,
) -> eyre::Result<()> {
    let (status, login) = texts(refusal);
    if intent.is_login() {
        read_packet(&mut connection, MAX_LOGIN_START_BYTES).await?;
        let reason = serde_json::json!({ "text": login }).to_string();
        let mut payload = Vec::new();
        netty::write_string(&mut payload, &reason)?;
        return write_frame(&mut connection, 0, &payload).await;
    }

    let request = read_packet(&mut connection, MAX_STATUS_REQUEST_BYTES).await?;
    let id = netty::read_varint(&mut request.as_slice())?;
    if id != 0 {
        bail!("expected a status request, got packet {id:#x}");
    }
    let response = serde_json::json!({
        "version": { "name": "Theatron", "protocol": -1 },
        "players": { "max": 0, "online": 0 },
        "description": { "text": status },
    })
    .to_string();
    let mut payload = Vec::new();
    netty::write_string(&mut payload, &response)?;
    write_frame(&mut connection, 0, &payload).await?;

    let ping = read_packet(&mut connection, MAX_PING_BYTES).await?;
    let mut reader = ping.as_slice();
    let id = netty::read_varint(&mut reader)?;
    if id != 1 {
        bail!("expected a ping request, got packet {id:#x}");
    }
    let token = netty::read_u64(&mut reader).wrap_err("reading ping payload")?;
    debug!("Answering status ping after refusal");
    write_frame(&mut connection, 1, &token.to_be_bytes()).await
}

async fn write_frame(connection: &mut TcpStream, id: i32, payload: &[u8]) -> eyre::Result<()> {
    let mut body = Vec::with_capacity(payload.len() + 1);
    netty::write_varint(&mut body, id)?;
    body.extend_from_slice(payload);
    let mut length = Vec::with_capacity(5);
    netty::write_varint(&mut length, body.len() as i32)?;
    connection.write_all(&length).await?;
    connection.write_all(&body).await?;
    Ok(())
}

/// The pre-1.7 kick packet: `0xFF`, then the message as length-prefixed UTF-16BE.
pub fn legacy_ping() -> Vec<u8> {
    let units: Vec<u16> = LEGACY_PING_TEXT.encode_utf16().collect();
    let mut out = Vec::with_capacity(3 + units.len() * 2);
    out.push(0xFF);
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for unit in units {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_ping_is_utf16_kick() {
        let bytes = legacy_ping();
        assert_eq!(&bytes[..5], [0xFF, 0x00, 57, 0x00, 0xA7]);
        assert_eq!(bytes.len(), 3 + 2 * 57);
    }
}
