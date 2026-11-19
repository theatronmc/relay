use std::{
    net::SocketAddr,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use eyre::Context;
use serde::{Deserialize, Deserializer, de};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "Config::default_drain_deadline_secs")]
    pub drain_deadline_secs: u64,
    #[serde(default)]
    pub listen: Listen,
    pub tls: Tls,
    pub token: Token,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Listen {
    pub minecraft: SocketAddr,
    pub agent: SocketAddr,
    pub ops: SocketAddr,
    /// Bedrock Relay Ports a token may carry, bound on `minecraft`'s IP.
    pub bedrock_ports: PortRange,
}

/// An inclusive port range, written `"from-to"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortRange {
    pub from: u16,
    pub to: u16,
}

impl PortRange {
    pub fn contains(self, port: u16) -> bool {
        (self.from..=self.to).contains(&port)
    }
}

impl FromStr for PortRange {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("expected a port range like \"20000-29999\", got {text:?}");
        let (from, to) = text.split_once('-').ok_or_else(invalid)?;
        let (from, to): (u16, u16) = (
            from.trim().parse().map_err(|_| invalid())?,
            to.trim().parse().map_err(|_| invalid())?,
        );
        // Port 0 would ask the OS for any port, which no token can name.
        if from == 0 || from > to {
            return Err(invalid());
        }
        Ok(Self { from, to })
    }
}

impl<'de> Deserialize<'de> for PortRange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Written as `public_keys = [...]`, or `public_key = "..."` for a single key.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "TokenTable")]
pub struct Token {
    /// The engine RS256 public keys a token may be signed with, one PEM file each.
    pub public_keys: Vec<PathBuf>,
    pub issuer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenTable {
    public_key: Option<PathBuf>,
    public_keys: Option<Vec<PathBuf>>,
    issuer: String,
}

impl TryFrom<TokenTable> for Token {
    type Error = &'static str;

    fn try_from(table: TokenTable) -> Result<Self, Self::Error> {
        let public_keys = match (table.public_key, table.public_keys) {
            (Some(key), None) => vec![key],
            (None, Some(keys)) if !keys.is_empty() => keys,
            (None, Some(_)) => return Err("token.public_keys must list at least one key"),
            (None, None) => return Err("token needs public_keys (or public_key)"),
            (Some(_), Some(_)) => return Err("token takes public_keys or public_key, not both"),
        };
        Ok(Self {
            public_keys,
            issuer: table.issuer,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub connections_per_minute: NonZeroU32,
    pub hellos_per_minute: NonZeroU32,
    pub players_per_address: usize,
    pub mbit_per_address: f64,
    /// New Bedrock flows per source IP.
    pub bedrock_flows_per_minute: NonZeroU32,
    /// Unconnected pings forwarded per source IP: a pong is 4 to 40 times its ping.
    pub bedrock_pongs_per_minute: NonZeroU32,
    pub bedrock_flow_idle_secs: u64,
    /// Minecraft connections per source IP not yet piped to an agent: reading the handshake,
    /// waiting for the attach, or being answered by the relay.
    pub minecraft_pending_per_ip: NonZeroUsize,
    pub minecraft_pending: NonZeroUsize,
    /// Agent connections per source IP still in the TLS handshake or before their first frame.
    pub agent_pending_per_ip: NonZeroUsize,
    pub agent_pending: NonZeroUsize,
}

impl Config {
    pub fn load(path: &std::path::Path) -> eyre::Result<Self> {
        let text = std::fs::read_to_string(path)
            .wrap_err_with(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).wrap_err_with(|| format!("parsing {}", path.display()))
    }

    pub fn drain_deadline(&self) -> Duration {
        Duration::from_secs(self.drain_deadline_secs)
    }

    fn default_drain_deadline_secs() -> u64 {
        30
    }
}

impl Limits {
    pub fn bedrock_flow_idle(&self) -> Duration {
        Duration::from_secs(self.bedrock_flow_idle_secs)
    }
}

impl Default for Listen {
    fn default() -> Self {
        Self {
            minecraft: ([0, 0, 0, 0], 25565).into(),
            agent: ([0, 0, 0, 0], 443).into(),
            ops: ([127, 0, 0, 1], 9100).into(),
            bedrock_ports: PortRange {
                from: 20_000,
                to: 29_999,
            },
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections_per_minute: NonZeroU32::new(30).unwrap(),
            hellos_per_minute: NonZeroU32::new(10).unwrap(),
            players_per_address: 20,
            mbit_per_address: 20.0,
            bedrock_flows_per_minute: NonZeroU32::new(30).unwrap(),
            bedrock_pongs_per_minute: NonZeroU32::new(60).unwrap(),
            bedrock_flow_idle_secs: 30,
            minecraft_pending_per_ip: NonZeroUsize::new(16).unwrap(),
            minecraft_pending: NonZeroUsize::new(1024).unwrap(),
            agent_pending_per_ip: NonZeroUsize::new(128).unwrap(),
            agent_pending: NonZeroUsize::new(1024).unwrap(),
        }
    }
}
