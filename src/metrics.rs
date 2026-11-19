use std::{
    fmt::Write,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
pub enum Direction {
    PlayerToAgent,
    AgentToPlayer,
}

impl Direction {
    const LABELS: [&str; 2] = ["player_to_agent", "agent_to_player"];
}

#[derive(Clone, Copy, Debug)]
pub enum Refusal {
    RateLimited,
    Offline,
    Full,
    AttachTimeout,
}

impl Refusal {
    const LABELS: [&str; 4] = ["rate_limited", "offline", "full", "attach_timeout"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }
}

/// Bedrock datagrams the relay drops instead of forwarding.
#[derive(Clone, Copy, Debug)]
pub enum BedrockRefusal {
    RateLimited,
    PlayerCap,
    NotRaknet,
    /// A port's concurrent-flow cap: spoofed sources must not open attaches without bound.
    FlowCap,
}

impl BedrockRefusal {
    const LABELS: [&str; 4] = ["rate_limited", "player_cap", "not_raknet", "flow_cap"];
}

#[derive(Clone, Copy)]
pub enum SessionOutcome {
    Ready,
    BadToken,
    AddressInUse,
    RateLimited,
    Protocol,
}

impl SessionOutcome {
    const LABELS: [&str; 5] = [
        "ready",
        "bad_token",
        "address_in_use",
        "rate_limited",
        "protocol",
    ];
}

#[derive(Clone, Copy)]
pub enum Listener {
    Minecraft,
    Agent,
}

impl Listener {
    const LABELS: [&str; 2] = ["minecraft", "agent"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }
}

/// Why a listener closed a pending connection.
#[derive(Clone, Copy, Debug)]
pub enum Dropped {
    /// Refused at accept: its source IP already held its share.
    PerIp,
    /// The oldest pending connection, closed to make room under the total cap.
    Evicted,
}

impl Dropped {
    const LABELS: [&str; 2] = ["per_ip", "evicted"];
}

#[derive(Clone, Copy)]
pub enum KeyReload {
    Ok,
    Failed,
}

impl KeyReload {
    const LABELS: [&str; 2] = ["ok", "failed"];
}

#[derive(Default)]
pub struct Metrics {
    bytes: [AtomicU64; Direction::LABELS.len()],
    refusals: [AtomicU64; Refusal::LABELS.len()],
    sessions: [AtomicU64; SessionOutcome::LABELS.len()],
    bedrock_bytes: [AtomicU64; Direction::LABELS.len()],
    bedrock_refusals: [AtomicU64; BedrockRefusal::LABELS.len()],
    bedrock_flows_opened: AtomicU64,
    bedrock_flows_active: AtomicUsize,
    signing_key_reloads: [AtomicU64; KeyReload::LABELS.len()],
    dropped: [[AtomicU64; Dropped::LABELS.len()]; Listener::LABELS.len()],
}

/// Counts one Bedrock flow as active until dropped.
pub struct ActiveFlow<'a>(&'a Metrics);

impl Drop for ActiveFlow<'_> {
    fn drop(&mut self) {
        self.0.bedrock_flows_active.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Metrics {
    pub fn bytes(&self, direction: Direction) -> &AtomicU64 {
        &self.bytes[direction as usize]
    }

    pub fn refused(&self, refusal: Refusal) {
        self.refusals[refusal as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn session(&self, outcome: SessionOutcome) {
        self.sessions[outcome as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn bedrock_bytes(&self, direction: Direction) -> &AtomicU64 {
        &self.bedrock_bytes[direction as usize]
    }

    pub fn bedrock_refused(&self, refusal: BedrockRefusal) {
        self.bedrock_refusals[refusal as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn signing_key_reload(&self, outcome: KeyReload) {
        self.signing_key_reloads[outcome as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn dropped(&self, listener: Listener, reason: Dropped) {
        self.dropped[listener as usize][reason as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn bedrock_flow(&self) -> ActiveFlow<'_> {
        self.bedrock_flows_opened.fetch_add(1, Ordering::Relaxed);
        self.bedrock_flows_active.fetch_add(1, Ordering::Relaxed);
        ActiveFlow(self)
    }

    /// Prometheus text exposition; the gauges come from the routing table, the trusted keys and
    /// the listeners' pending connections.
    pub fn render(
        &self,
        addresses: usize,
        players: usize,
        signing_keys: usize,
        pending: [usize; Listener::LABELS.len()],
    ) -> String {
        let mut out = String::new();
        gauge(
            &mut out,
            "relay_public_addresses_active",
            "Public Addresses routed to a connected agent.",
            addresses,
        );
        gauge(
            &mut out,
            "relay_players_active",
            "Login connections holding a player slot.",
            players,
        );
        counter(
            &mut out,
            "relay_bytes_total",
            "Bytes piped between players and agents.",
            "direction",
            &Direction::LABELS,
            &self.bytes,
        );
        counter(
            &mut out,
            "relay_refusals_total",
            "Minecraft connections answered by the relay instead of an agent.",
            "reason",
            &Refusal::LABELS,
            &self.refusals,
        );
        counter(
            &mut out,
            "relay_agent_sessions_total",
            "Agent hellos by outcome.",
            "outcome",
            &SessionOutcome::LABELS,
            &self.sessions,
        );
        gauge(
            &mut out,
            "relay_bedrock_flows_active",
            "Bedrock flows waiting for or holding an attach.",
            self.bedrock_flows_active.load(Ordering::Relaxed),
        );
        total(
            &mut out,
            "relay_bedrock_flows_total",
            "Bedrock flows opened.",
            &self.bedrock_flows_opened,
        );
        counter(
            &mut out,
            "relay_bedrock_bytes_total",
            "Bedrock datagram bytes forwarded between players and agents.",
            "direction",
            &Direction::LABELS,
            &self.bedrock_bytes,
        );
        counter(
            &mut out,
            "relay_bedrock_refusals_total",
            "Bedrock datagrams dropped by the relay.",
            "reason",
            &BedrockRefusal::LABELS,
            &self.bedrock_refusals,
        );
        gauge(
            &mut out,
            "relay_signing_keys_trusted",
            "Engine signing keys a token may be signed with.",
            signing_keys,
        );
        counter(
            &mut out,
            "relay_signing_key_reloads_total",
            "Signing key reloads on SIGHUP by outcome.",
            "outcome",
            &KeyReload::LABELS,
            &self.signing_key_reloads,
        );
        gauges(
            &mut out,
            "relay_connections_pending",
            "Connections accepted but not yet piped or past their first frame.",
            "listener",
            &Listener::LABELS,
            &pending,
        );
        let _ = writeln!(
            out,
            "# HELP relay_connections_dropped_total Pending connections closed by a pending cap.\n# TYPE relay_connections_dropped_total counter"
        );
        for (listener, counts) in Listener::LABELS.iter().zip(&self.dropped) {
            for (reason, count) in Dropped::LABELS.iter().zip(counts) {
                let count = count.load(Ordering::Relaxed);
                let _ = writeln!(
                    out,
                    "relay_connections_dropped_total{{listener=\"{listener}\",reason=\"{reason}\"}} {count}"
                );
            }
        }
        out
    }
}

fn gauge(out: &mut String, name: &str, help: &str, value: usize) {
    let _ = writeln!(
        out,
        "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}"
    );
}

fn gauges(
    out: &mut String,
    name: &str,
    help: &str,
    label: &str,
    values: &[&str],
    counts: &[usize],
) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
    for (value, count) in values.iter().zip(counts) {
        let _ = writeln!(out, "{name}{{{label}=\"{value}\"}} {count}");
    }
}

/// A counter with no labels.
fn total(out: &mut String, name: &str, help: &str, count: &AtomicU64) {
    let count = count.load(Ordering::Relaxed);
    let _ = writeln!(
        out,
        "# HELP {name} {help}\n# TYPE {name} counter\n{name} {count}"
    );
}

fn counter(
    out: &mut String,
    name: &str,
    help: &str,
    label: &str,
    values: &[&str],
    counts: &[AtomicU64],
) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} counter");
    for (value, count) in values.iter().zip(counts) {
        let count = count.load(Ordering::Relaxed);
        let _ = writeln!(out, "{name}{{{label}=\"{value}\"}} {count}");
    }
}
