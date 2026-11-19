use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use tempfile::TempDir;
use theatron_relay::{
    Relay,
    config::{self, Config, Limits, Listen, PortRange},
    contract::{ALPN, AgentMessage, RelayMessage, read_frame, write_frame},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::ServerName},
};

pub const ADDRESS_A: &str = "9t4wpzaxqt.play.theatronmc.com";
pub const WAIT: Duration = Duration::from_secs(5);

/// The committed core snapshot under `tests/fixtures/core/`; `scripts/sync-core-contract.sh`
/// rewrites it.
pub const CORE_SNAPSHOT: &str = "2026-11-18";
pub const FIXTURE_FILE: &str = "public-address-v1.json";

pub fn fixture_path() -> String {
    format!(
        "{}/tests/fixtures/core/{CORE_SNAPSHOT}/{FIXTURE_FILE}",
        env!("CARGO_MANIFEST_DIR")
    )
}

pub static FIXTURE: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(&std::fs::read_to_string(fixture_path()).unwrap()).unwrap()
});

/// A second test-only key pair, standing in for an engine's next signing key.
pub const ROTATION_PUBLIC_KEY: &str = include_str!("../fixtures/rotation/public.pem");
pub const ROTATION_PRIVATE_KEY: &str = include_str!("../fixtures/rotation/private.pem");

pub fn fixture_str(pointer: &str) -> &'static str {
    FIXTURE.pointer(pointer).and_then(Value::as_str).unwrap()
}

pub fn valid_token(name: &str) -> &'static str {
    token_named("/tokens/valid", name)
}

pub fn invalid_tokens() -> impl Iterator<Item = (&'static str, &'static str)> {
    FIXTURE["tokens"]["invalid"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap(), t["token"].as_str().unwrap()))
}

fn token_named(list: &str, name: &str) -> &'static str {
    FIXTURE
        .pointer(list)
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .and_then(|t| t["token"].as_str())
        .unwrap()
}

/// A server_a token that expires `seconds` from now, signed with the fixture's test key.
pub fn token_expiring_in(seconds: u64) -> String {
    sign("server_a", now() + seconds, None)
}

pub fn token_expiring_at(exp: u64) -> String {
    sign("server_a", exp, None)
}

/// A server_a token carrying `bedrockPort`, valid for an hour.
pub fn bedrock_token(port: u16) -> String {
    sign("server_a", now() + 3600, Some(port))
}

/// The fixture's valid token `name`, re-signed with `bedrockPort`, valid for an hour.
pub fn bedrock_token_of(name: &str, port: u16) -> String {
    sign(name, now() + 3600, Some(port))
}

pub fn bedrock_token_expiring_in(port: u16, seconds: u64) -> String {
    sign("server_a", now() + seconds, Some(port))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// The fixture's valid token `name`, valid for an hour, signed with `private_key_pem`.
pub fn token_signed_with(private_key_pem: &str, name: &str) -> String {
    sign_with(private_key_pem, name, now() + 3600, None)
}

fn sign(name: &str, exp: u64, bedrock_port: Option<u16>) -> String {
    sign_with(fixture_str("/keys/privateKeyPem"), name, exp, bedrock_port)
}

fn sign_with(private_key_pem: &str, name: &str, exp: u64, bedrock_port: Option<u16>) -> String {
    let mut claims = FIXTURE["tokens"]["valid"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap()["claims"]
        .clone();
    claims["iat"] = json!(now());
    claims["exp"] = json!(exp);
    if let Some(port) = bedrock_port {
        claims["bedrockPort"] = json!(port);
    }
    let key = EncodingKey::from_rsa_pem(private_key_pem.as_bytes()).unwrap();
    jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key).unwrap()
}

pub struct Certificate {
    pub cert_pem: String,
    pub key_pem: String,
    pub roots: Arc<RootCertStore>,
}

pub fn certificate() -> Certificate {
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(generated.cert.der().clone()).unwrap();
    Certificate {
        cert_pem: generated.cert.pem(),
        key_pem: generated.signing_key.serialize_pem(),
        roots: Arc::new(roots),
    }
}

pub fn write_credentials(dir: &Path, certificate: &Certificate) {
    std::fs::write(dir.join("cert.pem"), &certificate.cert_pem).unwrap();
    std::fs::write(dir.join("key.pem"), &certificate.key_pem).unwrap();
    std::fs::write(dir.join("engine.pem"), fixture_str("/keys/publicKeyPem")).unwrap();
}

pub struct TestRelay {
    pub relay: Relay,
    pub roots: Arc<RootCertStore>,
    /// The one port the relay's Bedrock range holds: free when the test started.
    pub bedrock_port: u16,
    /// Holds the credentials; the trusted keys are `engine-0.pem`, `engine-1.pem`, …
    pub dir: TempDir,
}

pub async fn start() -> TestRelay {
    start_with(|_| {}).await
}

pub async fn start_with(limits: impl FnOnce(&mut Limits)) -> TestRelay {
    start_configured(&[fixture_str("/keys/publicKeyPem")], limits).await
}

/// A relay listening on `[::]`, so IPv4 loopback and IPv6 loopback are two sources.
pub async fn start_dual_stack(limits: impl FnOnce(&mut Limits)) -> TestRelay {
    let public_keys = [fixture_str("/keys/publicKeyPem")];
    try_start_on(&public_keys, Ipv6Addr::UNSPECIFIED.into(), limits)
        .await
        .unwrap()
}

/// A relay trusting each of `public_keys`.
pub async fn start_trusting(public_keys: &[&str]) -> TestRelay {
    start_configured(public_keys, |_| {}).await
}

pub async fn try_start_trusting(public_keys: &[&str]) -> eyre::Result<TestRelay> {
    try_start_configured(public_keys, |_| {}).await
}

async fn start_configured(public_keys: &[&str], limits: impl FnOnce(&mut Limits)) -> TestRelay {
    try_start_configured(public_keys, limits).await.unwrap()
}

async fn try_start_configured(
    public_keys: &[&str],
    limits: impl FnOnce(&mut Limits),
) -> eyre::Result<TestRelay> {
    try_start_on(public_keys, Ipv4Addr::LOCALHOST.into(), limits).await
}

async fn try_start_on(
    public_keys: &[&str],
    ip: IpAddr,
    limits: impl FnOnce(&mut Limits),
) -> eyre::Result<TestRelay> {
    let dir = TempDir::new().unwrap();
    let certificate = certificate();
    write_credentials(dir.path(), &certificate);
    let public_keys = public_keys
        .iter()
        .enumerate()
        .map(|(i, pem)| {
            let path = dir.path().join(format!("engine-{i}.pem"));
            std::fs::write(&path, pem).unwrap();
            path
        })
        .collect();
    let local = SocketAddr::new(ip, 0);
    let bedrock_port = free_udp_port();
    let mut config = Config {
        drain_deadline_secs: 5,
        listen: Listen {
            minecraft: local,
            agent: local,
            ops: local,
            bedrock_ports: PortRange {
                from: bedrock_port,
                to: bedrock_port,
            },
        },
        tls: config::Tls {
            cert: dir.path().join("cert.pem"),
            key: dir.path().join("key.pem"),
        },
        token: config::Token {
            public_keys,
            issuer: fixture_str("/issuer").to_string(),
        },
        limits: Limits::default(),
    };
    limits(&mut config.limits);
    Ok(TestRelay {
        relay: Relay::start(config).await?,
        roots: certificate.roots,
        bedrock_port,
        dir,
    })
}

/// Below every OS's ephemeral range, so no client socket of a parallel test can take it while the
/// relay waits for a hello; the counter keeps parallel tests on distinct ports.
fn free_udp_port() -> u16 {
    static NEXT: LazyLock<AtomicU16> =
        LazyLock::new(|| AtomicU16::new(20_000 + (std::process::id() % 9_000) as u16));
    loop {
        let port = NEXT.fetch_add(1, Ordering::Relaxed);
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

pub type AgentStream = TlsStream<TcpStream>;

pub async fn dial(
    agent_addr: SocketAddr,
    roots: &Arc<RootCertStore>,
) -> std::io::Result<AgentStream> {
    dial_with_alpn(agent_addr, roots, Some(ALPN)).await
}

pub async fn dial_with_alpn(
    agent_addr: SocketAddr,
    roots: &Arc<RootCertStore>,
    alpn: Option<&[u8]>,
) -> std::io::Result<AgentStream> {
    let mut config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    config.alpn_protocols = alpn.into_iter().map(<[u8]>::to_vec).collect();
    let tcp = TcpStream::connect(agent_addr).await?;
    TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
}

/// A fake launcher agent: one control connection, plus player connections on demand.
pub struct Agent {
    pub control: AgentStream,
    agent_addr: SocketAddr,
    roots: Arc<RootCertStore>,
}

impl Agent {
    pub async fn connect(relay: &TestRelay) -> Self {
        Self {
            control: dial(relay.relay.agent_addr, &relay.roots).await.unwrap(),
            agent_addr: relay.relay.agent_addr,
            roots: relay.roots.clone(),
        }
    }

    /// Connects, says hello and returns the relay's first answer.
    pub async fn hello(relay: &TestRelay, token: &str) -> (Self, RelayMessage) {
        let mut agent = Self::connect(relay).await;
        agent
            .send(&AgentMessage::Hello {
                protocol: 1,
                token: token.to_string(),
            })
            .await;
        let answer = agent.recv().await;
        (agent, answer)
    }

    pub async fn ready(relay: &TestRelay, token: &str) -> Self {
        let (agent, answer) = Self::hello(relay, token).await;
        assert!(matches!(answer, RelayMessage::Ready { .. }), "{answer:?}");
        agent
    }

    pub async fn send(&mut self, message: &AgentMessage) {
        write_frame(&mut self.control, message).await.unwrap();
    }

    pub async fn recv(&mut self) -> RelayMessage {
        timeout(WAIT, read_frame(&mut self.control))
            .await
            .expect("no control frame in time")
            .unwrap()
    }

    pub async fn assert_closed(&mut self) {
        let mut rest = Vec::new();
        timeout(WAIT, self.control.read_to_end(&mut rest))
            .await
            .expect("control connection still open")
            .ok();
        assert!(rest.is_empty(), "unexpected bytes after close: {rest:?}");
    }

    /// Waits for `incoming`, then attaches a player connection for it.
    pub async fn accept_player(&mut self) -> (AgentStream, RelayMessage) {
        let incoming = self.recv().await;
        let RelayMessage::Incoming { connection_id, .. } = &incoming else {
            panic!("expected incoming, got {incoming:?}");
        };
        let stream = self.attach(connection_id).await;
        (stream, incoming)
    }

    pub async fn attach(&self, connection_id: &str) -> AgentStream {
        let mut stream = dial(self.agent_addr, &self.roots).await.unwrap();
        let attach = AgentMessage::Attach {
            connection_id: connection_id.to_string(),
        };
        write_frame(&mut stream, &attach).await.unwrap();
        stream
    }
}

pub fn varint(mut value: i32, out: &mut Vec<u8>) {
    loop {
        if value & !0x7F == 0 {
            out.push(value as u8);
            return;
        }
        out.push((value & 0x7F | 0x80) as u8);
        value = ((value as u32) >> 7) as i32;
    }
}

pub fn string(value: &str, out: &mut Vec<u8>) {
    varint(value.len() as i32, out);
    out.extend_from_slice(value.as_bytes());
}

pub fn packet(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(body.len() as i32, &mut out);
    out.extend_from_slice(body);
    out
}

pub fn handshake(address: &str, next_state: i32) -> Vec<u8> {
    let mut body = vec![0];
    varint(772, &mut body);
    string(address, &mut body);
    body.extend_from_slice(&25565u16.to_be_bytes());
    varint(next_state, &mut body);
    packet(&body)
}

pub fn login_start() -> Vec<u8> {
    let mut body = vec![0];
    string("Steve", &mut body);
    body.extend_from_slice(&[7; 16]);
    packet(&body)
}

pub async fn read_varint(stream: &mut (impl AsyncReadExt + Unpin)) -> i32 {
    let mut value = 0;
    for i in 0..5 {
        let byte = stream.read_u8().await.unwrap();
        value |= i32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            break;
        }
    }
    value
}

/// Reads one packet and returns its id and the JSON string that follows it.
pub async fn read_json_packet(stream: &mut (impl AsyncReadExt + Unpin)) -> (i32, Value) {
    let _length = read_varint(stream).await;
    let id = read_varint(stream).await;
    let len = read_varint(stream).await as usize;
    let mut text = vec![0; len];
    stream.read_exact(&mut text).await.unwrap();
    (id, serde_json::from_slice(&text).unwrap())
}

pub async fn minecraft(relay: &TestRelay) -> TcpStream {
    TcpStream::connect(relay.relay.minecraft_addr)
        .await
        .unwrap()
}

/// A server-list ping; returns the status description text after checking the pong.
pub async fn status(relay: &TestRelay, address: &str) -> String {
    let mut player = minecraft(relay).await;
    let mut bytes = handshake(address, 1);
    bytes.extend(packet(&[0]));
    player.write_all(&bytes).await.unwrap();
    let (id, status) = timeout(WAIT, read_json_packet(&mut player)).await.unwrap();
    assert_eq!(id, 0);
    player
        .write_all(&packet(&[1, 1, 2, 3, 4, 5, 6, 7, 8]))
        .await
        .unwrap();
    let mut pong = [0; 10];
    player.read_exact(&mut pong).await.unwrap();
    assert_eq!(pong, [9, 1, 1, 2, 3, 4, 5, 6, 7, 8]);
    status["description"]["text"].as_str().unwrap().to_string()
}

/// A login attempt the relay answers itself; returns the disconnect text.
pub async fn refused_login(relay: &TestRelay, address: &str) -> String {
    let mut player = minecraft(relay).await;
    let mut bytes = handshake(address, 2);
    bytes.extend(login_start());
    player.write_all(&bytes).await.unwrap();
    let (id, reason) = timeout(Duration::from_secs(15), read_json_packet(&mut player))
        .await
        .unwrap();
    assert_eq!(id, 0);
    reason["text"].as_str().unwrap().to_string()
}

pub async fn http_get(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: relay\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

/// Asserts the `/metrics` exposition holds `line` exactly.
pub async fn metric(relay: &TestRelay, line: &str) {
    let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
    assert!(
        metrics.lines().any(|l| l == line),
        "{line} missing:\n{metrics}"
    );
}
