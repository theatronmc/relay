use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use theatron_relay::{
    config::{Config, PortRange},
    contract::{
        AgentMessage, CloseReason, MAX_DATAGRAM_BYTES, RelayMessage, Transport, encode_datagram,
        read_datagram, read_frame,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UdpSocket,
    time::{sleep, timeout},
};

use crate::support::{
    Agent, AgentStream, TestRelay, WAIT, bedrock_token, bedrock_token_expiring_in,
    bedrock_token_of, http_get, start, start_with, valid_token,
};

const MAGIC: [u8; 16] = [
    0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78,
];
/// Long enough for anything the relay would forward, short enough to keep the suite quick.
const SILENCE: Duration = Duration::from_millis(700);

fn ping() -> Vec<u8> {
    let mut datagram = vec![0x01];
    datagram.extend(0x3c6e_u64.to_be_bytes());
    datagram.extend(MAGIC);
    datagram.extend(7_u64.to_be_bytes());
    datagram
}

fn open_request() -> Vec<u8> {
    let mut datagram = vec![0x05];
    datagram.extend(MAGIC);
    datagram.push(11);
    datagram.resize(1_200, 0);
    datagram
}

/// A fake Bedrock client: one UDP socket, so one flow.
struct Client {
    socket: UdpSocket,
    relay: SocketAddr,
}

impl Client {
    async fn new(relay: &TestRelay) -> Self {
        Self {
            socket: UdpSocket::bind("127.0.0.1:0").await.unwrap(),
            relay: ([127, 0, 0, 1], relay.bedrock_port).into(),
        }
    }

    fn port(&self) -> u16 {
        self.socket.local_addr().unwrap().port()
    }

    async fn send(&self, datagram: &[u8]) {
        self.socket.send_to(datagram, self.relay).await.unwrap();
    }

    async fn recv(&self) -> Vec<u8> {
        let mut buf = vec![0; 2048];
        let (len, from) = timeout(WAIT, self.socket.recv_from(&mut buf))
            .await
            .expect("no datagram in time")
            .unwrap();
        assert_eq!(from, self.relay);
        buf.truncate(len);
        buf
    }
}

fn port_is_free(port: u16) -> bool {
    std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok()
}

/// The relay closes a port a moment after its session ends.
async fn assert_port_released(port: u16) {
    let started = Instant::now();
    while !port_is_free(port) {
        assert!(started.elapsed() < WAIT, "port {port} still bound");
        sleep(Duration::from_millis(50)).await;
    }
}

/// Waits for a Bedrock `incoming` from `client` and returns its connection id.
async fn expect_incoming(agent: &mut Agent, client: &Client) -> String {
    match agent.recv().await {
        RelayMessage::Incoming {
            connection_id,
            client_address,
            client_port,
            transport,
        } => {
            assert_eq!(client_address, "127.0.0.1");
            assert_eq!(client_port, client.port());
            assert_eq!(transport, Some(Transport::Bedrock));
            connection_id
        }
        other => panic!("expected incoming, got {other:?}"),
    }
}

async fn expect_no_control_frame(agent: &mut Agent) {
    let frame = timeout(SILENCE, read_frame::<RelayMessage>(&mut agent.control)).await;
    assert!(frame.is_err(), "unexpected {frame:?}");
}

async fn next_datagram(stream: &mut AgentStream) -> Vec<u8> {
    timeout(WAIT, read_datagram(stream))
        .await
        .expect("no datagram in time")
        .unwrap()
}

async fn send_datagram(stream: &mut AgentStream, datagram: &[u8]) {
    stream
        .write_all(&encode_datagram(datagram).unwrap())
        .await
        .unwrap();
    stream.flush().await.unwrap();
}

async fn assert_attach_closed(stream: &mut AgentStream) {
    let mut rest = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut rest))
        .await
        .expect("attach still open")
        .ok();
}

async fn metric(relay: &TestRelay, line: &str) {
    let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
    assert!(
        metrics.lines().any(|l| l == line),
        "{line} missing:\n{metrics}"
    );
}

#[tokio::test]
async fn a_hello_with_a_bedrock_port_binds_it_and_one_without_does_not() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let _java_only = Agent::ready(&relay, valid_token("server_a")).await;
    assert!(port_is_free(port));

    let mut agent = Agent::ready(&relay, &bedrock_token(port)).await;
    assert!(!port_is_free(port));
    let client = Client::new(&relay).await;
    client.send(&ping()).await;
    expect_incoming(&mut agent, &client).await;
}

#[tokio::test]
async fn a_bedrock_port_outside_the_range_is_a_bad_token() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let (mut agent, answer) = Agent::hello(&relay, &bedrock_token(port - 1)).await;
    assert_eq!(
        answer,
        RelayMessage::Closed {
            reason: CloseReason::BadToken
        }
    );
    agent.assert_closed().await;
    metric(
        &relay,
        "relay_agent_sessions_total{outcome=\"bad_token\"} 1",
    )
    .await;
}

#[tokio::test]
async fn a_renewal_changing_the_bedrock_port_is_a_bad_token_and_closes_it() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let mut agent = Agent::ready(&relay, &bedrock_token(port)).await;
    agent
        .send(&AgentMessage::Renew {
            token: valid_token("server_a").to_string(),
        })
        .await;
    assert_eq!(
        agent.recv().await,
        RelayMessage::Closed {
            reason: CloseReason::BadToken
        }
    );
    assert_port_released(port).await;
}

#[tokio::test]
async fn the_port_closes_with_its_session_and_binds_again() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let mut expiring = Agent::ready(&relay, &bedrock_token_expiring_in(port, 2)).await;
    assert_eq!(
        expiring.recv().await,
        RelayMessage::Closed {
            reason: CloseReason::Expired
        }
    );
    assert_port_released(port).await;

    let lost = Agent::ready(&relay, &bedrock_token(port)).await;
    assert!(!port_is_free(port));
    drop(lost);
    assert_port_released(port).await;

    let mut agent = Agent::ready(&relay, &bedrock_token(port)).await;
    let client = Client::new(&relay).await;
    client.send(&ping()).await;
    expect_incoming(&mut agent, &client).await;
}

#[tokio::test]
async fn another_server_naming_a_held_port_is_refused() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let mut holder = Agent::ready(&relay, &bedrock_token(port)).await;

    let (_intruder, answer) = Agent::hello(&relay, &bedrock_token_of("server_b", port)).await;

    assert_eq!(
        answer,
        RelayMessage::Closed {
            reason: CloseReason::AddressInUse
        }
    );
    // The holder keeps its port and its players.
    let client = Client::new(&relay).await;
    client.send(&ping()).await;
    expect_incoming(&mut holder, &client).await;
}

#[tokio::test]
async fn a_takeover_by_the_same_server_moves_the_port_and_its_flows() {
    let relay = start().await;
    let port = relay.bedrock_port;
    let mut first = Agent::ready(&relay, &bedrock_token(port)).await;
    let playing = Client::new(&relay).await;
    playing.send(&open_request()).await;
    let connection_id = expect_incoming(&mut first, &playing).await;
    let mut piped = first.attach(&connection_id).await;
    next_datagram(&mut piped).await;

    let mut second = Agent::ready(&relay, &bedrock_token(port)).await;
    assert_eq!(
        first.recv().await,
        RelayMessage::Closed {
            reason: CloseReason::TakenOver
        }
    );
    assert!(!port_is_free(port));
    playing.send(b"\x84still here").await;
    assert_eq!(next_datagram(&mut piped).await, b"\x84still here");
    let newcomer = Client::new(&relay).await;
    newcomer.send(&ping()).await;
    expect_incoming(&mut second, &newcomer).await;

    let _java_only = Agent::ready(&relay, valid_token("server_a")).await;
    assert_port_released(port).await;
}

#[tokio::test]
async fn a_datagram_without_the_raknet_magic_starts_no_flow() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let stranger = Client::new(&relay).await;
    stranger.send(b"\x84\x00\x00\x00\x40").await;
    stranger.send(&[0x05; 40]).await;
    let pinger = Client::new(&relay).await;
    pinger.send(&ping()).await;
    expect_incoming(&mut agent, &pinger).await;
    expect_no_control_frame(&mut agent).await;
    metric(
        &relay,
        "relay_bedrock_refusals_total{reason=\"not_raknet\"} 2",
    )
    .await;
}

#[tokio::test]
async fn pings_over_the_limit_are_dropped() {
    let relay = start_with(|limits| limits.bedrock_pongs_per_minute = 2.try_into().unwrap()).await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let client = Client::new(&relay).await;
    for _ in 0..3 {
        client.send(&ping()).await;
    }
    let connection_id = expect_incoming(&mut agent, &client).await;
    let mut piped = agent.attach(&connection_id).await;
    assert_eq!(next_datagram(&mut piped).await, ping());
    assert_eq!(next_datagram(&mut piped).await, ping());
    assert!(timeout(SILENCE, read_datagram(&mut piped)).await.is_err());
    metric(
        &relay,
        "relay_bedrock_refusals_total{reason=\"rate_limited\"} 1",
    )
    .await;
}

#[tokio::test]
async fn one_port_holds_at_most_64_flows_whatever_their_sources() {
    let relay = start_with(|limits| {
        limits.bedrock_flows_per_minute = 1_000.try_into().unwrap();
        limits.bedrock_pongs_per_minute = 1_000.try_into().unwrap();
    })
    .await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let mut clients = Vec::new();
    for _ in 0..64 {
        let client = Client::new(&relay).await;
        client.send(&ping()).await;
        expect_incoming(&mut agent, &client).await;
        clients.push(client);
    }
    Client::new(&relay).await.send(&ping()).await;
    expect_no_control_frame(&mut agent).await;
    metric(
        &relay,
        "relay_bedrock_refusals_total{reason=\"flow_cap\"} 1",
    )
    .await;
}

#[tokio::test]
async fn new_flows_over_the_limit_are_dropped() {
    let relay = start_with(|limits| limits.bedrock_flows_per_minute = 1.try_into().unwrap()).await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let first = Client::new(&relay).await;
    first.send(&ping()).await;
    expect_incoming(&mut agent, &first).await;
    Client::new(&relay).await.send(&ping()).await;
    expect_no_control_frame(&mut agent).await;
    metric(
        &relay,
        "relay_bedrock_refusals_total{reason=\"rate_limited\"} 1",
    )
    .await;
}

#[tokio::test]
async fn a_join_over_the_player_cap_is_dropped_but_pings_pass() {
    let relay = start_with(|limits| limits.players_per_address = 1).await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let player = Client::new(&relay).await;
    player.send(&open_request()).await;
    let connection_id = expect_incoming(&mut agent, &player).await;
    let _piped = agent.attach(&connection_id).await;
    metric(&relay, "relay_players_active 1").await;

    Client::new(&relay).await.send(&open_request()).await;
    let pinger = Client::new(&relay).await;
    pinger.send(&ping()).await;
    let connection_id = expect_incoming(&mut agent, &pinger).await;
    let mut piped = agent.attach(&connection_id).await;
    assert_eq!(next_datagram(&mut piped).await, ping());

    pinger.send(&open_request()).await;
    assert!(timeout(SILENCE, read_datagram(&mut piped)).await.is_err());
    metric(
        &relay,
        "relay_bedrock_refusals_total{reason=\"player_cap\"} 2",
    )
    .await;
}

#[tokio::test]
async fn an_idle_flow_closes_its_attach() {
    let relay = start_with(|limits| limits.bedrock_flow_idle_secs = 1).await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let client = Client::new(&relay).await;
    client.send(&ping()).await;
    let connection_id = expect_incoming(&mut agent, &client).await;
    let mut piped = agent.attach(&connection_id).await;
    next_datagram(&mut piped).await;
    let started = Instant::now();
    assert_attach_closed(&mut piped).await;
    assert!(started.elapsed() >= Duration::from_millis(900));

    client.send(&ping()).await;
    expect_incoming(&mut agent, &client).await;
}

#[tokio::test]
async fn a_flow_the_agent_never_attaches_ends() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let client = Client::new(&relay).await;
    client.send(&ping()).await;
    let connection_id = expect_incoming(&mut agent, &client).await;
    sleep(Duration::from_millis(10_500)).await;

    let mut late = agent.attach(&connection_id).await;
    let answer: RelayMessage = read_frame(&mut late).await.unwrap();
    assert_eq!(
        answer,
        RelayMessage::Closed {
            reason: CloseReason::Protocol
        }
    );
    client.send(&ping()).await;
    expect_incoming(&mut agent, &client).await;
}

#[tokio::test]
async fn datagrams_are_framed_both_ways() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let client = Client::new(&relay).await;
    let sent = [open_request(), b"\x84\x00\x00\x00".to_vec(), vec![0xc0; 7]];
    for datagram in &sent {
        client.send(datagram).await;
    }
    let connection_id = expect_incoming(&mut agent, &client).await;
    let mut piped = agent.attach(&connection_id).await;
    for datagram in &sent {
        assert_eq!(&next_datagram(&mut piped).await, datagram);
    }

    send_datagram(&mut piped, b"\x06reply").await;
    send_datagram(&mut piped, &[0x80; MAX_DATAGRAM_BYTES]).await;
    assert_eq!(client.recv().await, b"\x06reply");
    assert_eq!(client.recv().await, [0x80; MAX_DATAGRAM_BYTES]);

    let upstream: usize = sent.iter().map(Vec::len).sum();
    let downstream = 6 + MAX_DATAGRAM_BYTES;
    metric(&relay, "relay_bedrock_flows_total 1").await;
    metric(&relay, "relay_bedrock_flows_active 1").await;
    metric(
        &relay,
        &format!("relay_bedrock_bytes_total{{direction=\"player_to_agent\"}} {upstream}"),
    )
    .await;
    metric(
        &relay,
        &format!("relay_bedrock_bytes_total{{direction=\"agent_to_player\"}} {downstream}"),
    )
    .await;

    let oversized = ((MAX_DATAGRAM_BYTES + 1) as u16).to_be_bytes();
    piped.write_all(&oversized).await.unwrap();
    piped.flush().await.unwrap();
    assert_attach_closed(&mut piped).await;
}

const MINIMAL_CONFIG: &str = r#"
[tls]
cert = "cert.pem"
key = "key.pem"

[token]
public_key = "engine.pem"
issuer = "https://engine.example.test"
"#;

#[test]
fn the_bedrock_settings_default_to_the_engine_range() {
    let config: Config = toml::from_str(MINIMAL_CONFIG).unwrap();
    assert_eq!(
        config.listen.bedrock_ports,
        PortRange {
            from: 20_000,
            to: 29_999
        }
    );
    assert_eq!(config.limits.bedrock_flows_per_minute.get(), 30);
    assert_eq!(config.limits.bedrock_pongs_per_minute.get(), 60);
    assert_eq!(config.limits.bedrock_flow_idle_secs, 30);
}

#[test]
fn the_bedrock_range_is_read_from_the_config() {
    let parse = |range: &str| {
        toml::from_str::<Config>(&format!(
            "{MINIMAL_CONFIG}\n[listen]\nbedrock_ports = \"{range}\"\n"
        ))
        .map(|config| config.listen.bedrock_ports)
    };
    assert_eq!(
        parse("21000 - 21009").unwrap(),
        PortRange {
            from: 21_000,
            to: 21_009
        }
    );
    for invalid in ["21009-21000", "0-10", "21000", "a-b", "20000-70000"] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
    assert!(
        toml::from_str::<Config>(&format!("{MINIMAL_CONFIG}\n[limits]\nbedrock_pings = 1\n"))
            .is_err()
    );
}
