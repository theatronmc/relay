use std::{
    net::{SocketAddr, TcpListener},
    process::{Child, Command, Stdio},
    time::Duration,
};

use tempfile::TempDir;
use theatron_relay::contract::{AgentMessage, CloseReason, RelayMessage, read_frame, write_frame};
use tokio::time::{sleep, timeout};

use crate::support::{
    ROTATION_PRIVATE_KEY, ROTATION_PUBLIC_KEY, WAIT, certificate, dial, fixture_str, http_get,
    token_signed_with, valid_token, write_credentials,
};

fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

struct Process {
    child: Child,
    agent_addr: SocketAddr,
    ops_addr: SocketAddr,
    dir: TempDir,
}

impl Process {
    fn spawn(certificate: &crate::support::Certificate) -> Self {
        Self::spawn_with_keys(certificate, r#"public_key = "engine.pem""#)
    }

    /// `token_keys` is the `[token]` key line; relative paths resolve in the relay's directory.
    fn spawn_with_keys(certificate: &crate::support::Certificate, token_keys: &str) -> Self {
        let dir = TempDir::new().unwrap();
        write_credentials(dir.path(), certificate);
        let (agent_addr, ops_addr) = (free_addr(), free_addr());
        let config = format!(
            r#"drain_deadline_secs = 5

[listen]
minecraft = "{minecraft}"
agent = "{agent_addr}"
ops = "{ops_addr}"
bedrock_ports = "20000-29999"

[tls]
cert = "{dir}/cert.pem"
key = "{dir}/key.pem"

[token]
{token_keys}
issuer = "{issuer}"

[limits]
connections_per_minute = 30
hellos_per_minute = 10
players_per_address = 20
mbit_per_address = 20
bedrock_flows_per_minute = 30
bedrock_pongs_per_minute = 60
bedrock_flow_idle_secs = 30
minecraft_pending_per_ip = 16
minecraft_pending = 1024
agent_pending_per_ip = 128
agent_pending = 1024
"#,
            minecraft = free_addr(),
            dir = dir.path().display(),
            issuer = fixture_str("/issuer"),
        );
        let path = dir.path().join("relay.toml");
        std::fs::write(&path, config).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_theatron-relay"))
            .arg(&path)
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            child,
            agent_addr,
            ops_addr,
            dir,
        }
    }

    fn signal(&self, name: &str) {
        let status = Command::new("sh")
            .args(["-c", &format!("kill -{name} {}", self.child.id())])
            .status()
            .unwrap();
        assert!(status.success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn the_binary_drains_on_sigterm() {
    let certificate = certificate();
    let mut relay = Process::spawn(&certificate);
    let mut control = retry(|| dial(relay.agent_addr, &certificate.roots)).await;
    let hello = AgentMessage::Hello {
        protocol: 1,
        token: valid_token("server_a").to_string(),
    };
    write_frame(&mut control, &hello).await.unwrap();
    let ready: RelayMessage = read_frame(&mut control).await.unwrap();
    assert!(matches!(ready, RelayMessage::Ready { .. }), "{ready:?}");

    relay.signal("TERM");
    let drained: RelayMessage = timeout(WAIT, read_frame(&mut control))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        drained,
        RelayMessage::Closed {
            reason: CloseReason::Draining
        }
    );
    let exited = retry_sync(|| relay.child.try_wait().ok().flatten()).await;
    assert!(exited.success());
}

#[tokio::test]
async fn the_binary_reloads_its_certificate_on_sighup() {
    let first = certificate();
    let relay = Process::spawn(&first);
    retry(|| dial(relay.agent_addr, &first.roots)).await;

    let second = certificate();
    write_credentials(relay.dir.path(), &second);
    assert!(dial(relay.agent_addr, &second.roots).await.is_err());
    relay.signal("HUP");
    retry(|| dial(relay.agent_addr, &second.roots)).await;
}

#[tokio::test]
async fn the_binary_reloads_its_signing_keys_on_sighup() {
    let certificate = certificate();
    let relay = Process::spawn_with_keys(&certificate, r#"public_keys = ["engine.pem"]"#);
    let mut control = retry(|| dial(relay.agent_addr, &certificate.roots)).await;
    let hello = AgentMessage::Hello {
        protocol: 1,
        token: valid_token("server_a").to_string(),
    };
    write_frame(&mut control, &hello).await.unwrap();
    let ready: RelayMessage = read_frame(&mut control).await.unwrap();
    assert!(matches!(ready, RelayMessage::Ready { .. }), "{ready:?}");

    std::fs::write(relay.dir.path().join("engine.pem"), ROTATION_PUBLIC_KEY).unwrap();
    relay.signal("HUP");
    retry(async || {
        let metrics = http_get(relay.ops_addr, "/metrics").await;
        metrics
            .contains("relay_signing_key_reloads_total{outcome=\"ok\"} 1")
            .then_some(())
            .ok_or(())
    })
    .await;

    let renew = AgentMessage::Renew {
        token: valid_token("server_a").to_string(),
    };
    write_frame(&mut control, &renew).await.unwrap();
    let refused: RelayMessage = timeout(WAIT, read_frame(&mut control))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refused,
        RelayMessage::Closed {
            reason: CloseReason::BadToken
        }
    );

    let mut rotated = dial(relay.agent_addr, &certificate.roots).await.unwrap();
    let hello = AgentMessage::Hello {
        protocol: 1,
        token: token_signed_with(ROTATION_PRIVATE_KEY, "server_a"),
    };
    write_frame(&mut rotated, &hello).await.unwrap();
    let ready: RelayMessage = read_frame(&mut rotated).await.unwrap();
    assert!(matches!(ready, RelayMessage::Ready { .. }), "{ready:?}");
}

async fn retry<T, E, F: Future<Output = Result<T, E>>>(mut attempt: impl FnMut() -> F) -> T {
    for _ in 0..50 {
        if let Ok(value) = attempt().await {
            return value;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("gave up after 5 s");
}

async fn retry_sync<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    for _ in 0..50 {
        if let Some(value) = attempt() {
            return value;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("gave up after 5 s");
}
