use std::io::{self, Read};

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::hostname;

const VARINT_MAX_BYTES: usize = 5;
const MAX_STRING_BYTES: usize = 32767 * 3;
/// A pre-1.7 client opens with `FE 01 FA`, which reads as length 254 followed by `0xFA`.
const LEGACY_PING_LENGTH: i32 = 254;
const LEGACY_PING_MARKER: u8 = 0xFA;
const FORGE_MARKERS: [&str; 3] = ["\0FML3\0", "\0FML2\0", "\0FML\0"];

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("packet length {0} is out of bounds")]
    TooLarge(i32),
    #[error("legacy server list ping")]
    LegacyServerListPing,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn accumulate(value: &mut i32, index: usize, byte: u8) -> bool {
    *value |= ((byte & 0x7F) as i32) << (7 * index);
    byte & 0x80 == 0
}

async fn read_varint_async(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<i32> {
    let mut value = 0;
    for index in 0..VARINT_MAX_BYTES {
        if accumulate(&mut value, index, reader.read_u8().await?) {
            return Ok(value);
        }
    }
    Err(invalid("VarInt is too long"))
}

pub fn read_varint(reader: &mut impl Read) -> io::Result<i32> {
    let mut value = 0;
    for index in 0..VARINT_MAX_BYTES {
        if accumulate(&mut value, index, read_u8(reader)?) {
            return Ok(value);
        }
    }
    Err(invalid("VarInt is too long"))
}

pub fn write_varint(out: &mut Vec<u8>, mut value: i32) -> io::Result<()> {
    for _ in 0..VARINT_MAX_BYTES {
        if value & !0x7F == 0 {
            out.push(value as u8);
            return Ok(());
        }
        out.push(((value & 0x7F) | 0x80) as u8);
        value >>= 7;
    }
    Err(invalid("VarInt does not fit in 5 bytes"))
}

pub fn write_string(out: &mut Vec<u8>, value: &str) -> io::Result<()> {
    write_varint(out, value.len() as i32)?;
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn read_u8(reader: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0];
    reader.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn read_u16(reader: &mut impl Read) -> io::Result<u16> {
    let mut bytes = [0; 2];
    reader.read_exact(&mut bytes)?;
    Ok(u16::from_be_bytes(bytes))
}

pub fn read_u64(reader: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_be_bytes(bytes))
}

fn read_string(reader: &mut impl Read) -> io::Result<String> {
    let length =
        usize::try_from(read_varint(reader)?).map_err(|_| invalid("negative string length"))?;
    if length > MAX_STRING_BYTES {
        return Err(invalid("string is too long"));
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| invalid("string is not UTF-8"))
}

/// Reads one length-prefixed frame and returns its body.
pub async fn read_packet(
    mut reader: impl AsyncRead + Unpin,
    max_size: usize,
) -> Result<Vec<u8>, ReadError> {
    let length = read_varint_async(&mut reader).await?;
    let size = usize::try_from(length)
        .ok()
        .filter(|&size| size <= max_size);
    let Some(size) = size else {
        if length == LEGACY_PING_LENGTH && reader.read_u8().await? == LEGACY_PING_MARKER {
            return Err(ReadError::LegacyServerListPing);
        }
        return Err(ReadError::TooLarge(length));
    };
    let mut body = vec![0; size];
    let mut filled = 0;
    if length == LEGACY_PING_LENGTH {
        let first = reader.read_u8().await?;
        if first == LEGACY_PING_MARKER {
            return Err(ReadError::LegacyServerListPing);
        }
        body[0] = first;
        filled = 1;
    }
    reader.read_exact(&mut body[filled..]).await?;
    Ok(body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeType {
    Status,
    Login,
    Transfer,
}

impl HandshakeType {
    pub fn is_login(self) -> bool {
        matches!(self, Self::Login | Self::Transfer)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Login => "login",
            Self::Transfer => "transfer",
        }
    }
}

#[derive(Debug)]
pub struct Handshake {
    address: String,
    pub next_state: HandshakeType,
}

impl Handshake {
    pub fn new(packet: &[u8]) -> eyre::Result<Self> {
        let mut reader = packet;
        let id = read_varint(&mut reader)?;
        if id != 0 {
            eyre::bail!("expected a handshake, got packet {id:#x}");
        }
        read_varint(&mut reader)?;
        let address = read_string(&mut reader)?;
        read_u16(&mut reader)?;
        let next_state = match read_varint(&mut reader)? {
            1 => HandshakeType::Status,
            2 => HandshakeType::Login,
            3 => HandshakeType::Transfer,
            other => eyre::bail!("unknown handshake next state {other}"),
        };
        Ok(Self {
            address,
            next_state,
        })
    }

    /// The requested hostname without a Forge marker, in canonical form.
    pub fn normalized_address(&self) -> Option<String> {
        let address = FORGE_MARKERS
            .iter()
            .find_map(|marker| self.address.strip_suffix(marker))
            .unwrap_or(&self.address);
        hostname::normalize(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(value: i32) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        write_varint(&mut out, value)?;
        Ok(out)
    }

    #[test]
    fn varint_round_trips_non_negative_values() {
        for value in [0, 1, 127, 128, 255, 25565, 2_097_151, i32::MAX] {
            let bytes = varint(value).unwrap();
            assert_eq!(read_varint(&mut bytes.as_slice()).unwrap(), value);
        }
        assert_eq!(varint(300).unwrap(), [0xAC, 0x02]);
    }

    #[test]
    fn varint_decodes_negative_and_rejects_overlong() {
        let minus_one = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F];
        assert_eq!(read_varint(&mut minus_one.as_slice()).unwrap(), -1);
        assert!(read_varint(&mut [0x80; 5].as_slice()).is_err());
        assert!(read_varint(&mut [0x80].as_slice()).is_err());
        assert!(varint(-1).is_err());
    }

    #[tokio::test]
    async fn read_packet_detects_legacy_ping() {
        let result = read_packet(&[0xFE, 0x01, 0xFA][..], 512).await;
        assert!(matches!(result, Err(ReadError::LegacyServerListPing)));
        let result = read_packet(&[0xFE, 0x01, 0xFA][..], 1).await;
        assert!(matches!(result, Err(ReadError::LegacyServerListPing)));
    }

    #[tokio::test]
    async fn read_packet_bounds_length() {
        let result = read_packet(&[0x05, 1, 2, 3, 4, 5][..], 4).await;
        assert!(matches!(result, Err(ReadError::TooLarge(5))));
        let body = read_packet(&[0x03, 7, 8, 9, 10][..], 4).await.unwrap();
        assert_eq!(body, [7, 8, 9]);
    }

    fn handshake(address: &str, state: i32) -> Vec<u8> {
        let mut packet = Vec::new();
        write_varint(&mut packet, 0).unwrap();
        write_varint(&mut packet, 770).unwrap();
        write_string(&mut packet, address).unwrap();
        packet.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut packet, state).unwrap();
        packet
    }

    #[test]
    fn handshake_parses_and_normalizes() {
        let parsed = Handshake::new(&handshake("Play.Example.COM\0FML2\0", 2)).unwrap();
        assert_eq!(parsed.next_state, HandshakeType::Login);
        assert_eq!(
            parsed.normalized_address().as_deref(),
            Some("play.example.com")
        );
        assert!(Handshake::new(&handshake("a.b", 4)).is_err());
        assert!(
            !Handshake::new(&handshake("a.b", 1))
                .unwrap()
                .next_state
                .is_login()
        );
    }
}
