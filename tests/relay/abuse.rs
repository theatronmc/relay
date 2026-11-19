//! Floods and slow peers: the relay refuses new work past its caps, keeps what it already serves,
//! and holds nothing longer than its timeouts.

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    num::NonZeroUsize,
    time::{Duration, Instant},
};

use theatron_relay::contract::{AgentMessage, RelayMessage, read_frame, write_frame};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    time::{sleep, timeout},
};

use crate::support::{
    ADDRESS_A, Agent, TestRelay, WAIT, bedrock_token, dial, handshake, http_get, login_start,
    metric, minecraft, packet, read_json_packet, refused_login, start_dual_stack, start_with,
    status, valid_token,
};

const OFFLINE_STATUS: &str = "This Theatron server is offline";
/// Long enough for anything the relay would send, short enough to keep the suite quick.
const SILENCE: Duration = Duration::from_millis(700);

/// The relay closed the connection without writing a byte.
async fn assert_dropped(stream: &mut TcpStream) {
    let mut rest = Vec::new();
    let read = timeout(WAIT, stream.read_to_end(&mut rest))
        .await
        .expect("connection still open");
    assert!(rest.is_empty(), "unexpected bytes: {rest:?} ({read:?})");
}

async fn assert_open(stream: &mut TcpStream) {
    let mut byte = [0];
    let read = timeout(SILENCE, stream.read(&mut byte)).await;
    assert!(read.is_err(), "connection ended: {read:?}");
}

/// Polls `/metrics` until it holds `line`; gauges follow connections a moment late.
async fn eventually_metric(relay: &TestRelay, line: &str) {
    let started = Instant::now();
    loop {
        let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
        if metrics.lines().any(|l| l == line) {
            return;
        }
        assert!(started.elapsed() < WAIT, "{line} missing:\n{metrics}");
        sleep(Duration::from_millis(50)).await;
    }
}

async fn connect(addr: SocketAddr) -> TcpStream {
    TcpStream::connect(addr).await.unwrap()
}

fn nz(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn dropped(listener: &str, reason: &str, count: usize) -> String {
    format!(
        "relay_connections_dropped_total{{listener=\"{listener}\",reason=\"{reason}\"}} {count}"
    )
}

fn pending(listener: &str, count: usize) -> String {
    format!("relay_connections_pending{{listener=\"{listener}\"}} {count}")
}

#[tokio::test]
async fn silent_minecraft_connections_from_one_ip_are_capped() {
    let relay = start_with(|limits| limits.minecraft_pending_per_ip = nz(4)).await;
    let mut silent = Vec::new();
    for _ in 0..4 {
        silent.push(minecraft(&relay).await);
    }
    eventually_metric(&relay, &pending("minecraft", 4)).await;

    let mut over = minecraft(&relay).await;
    assert_dropped(&mut over).await;
    for connection in &mut silent {
        assert_open(connection).await;
    }
    metric(&relay, &dropped("minecraft", "per_ip", 1)).await;

    drop(silent);
    eventually_metric(&relay, &pending("minecraft", 0)).await;
    assert_eq!(
        status(&relay, "nobody.play.theatronmc.com").await,
        OFFLINE_STATUS
    );
}

#[tokio::test]
async fn a_full_minecraft_listener_evicts_its_oldest_pending_connection_for_a_newcomer() {
    let relay = start_with(|limits| {
        limits.minecraft_pending_per_ip = nz(100);
        limits.minecraft_pending = nz(8);
    })
    .await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(minecraft(&relay).await);
        eventually_metric(&relay, &pending("minecraft", silent.len())).await;
    }

    assert_eq!(
        status(&relay, "nobody.play.theatronmc.com").await,
        OFFLINE_STATUS
    );
    assert_dropped(&mut silent[0]).await;
    assert_eq!(
        refused_login(&relay, "nobody.play.theatronmc.com").await,
        "This Theatron server isn't online right now."
    );
    let mut player = minecraft(&relay).await;
    let sent = handshake(ADDRESS_A, 2);
    player.write_all(&sent).await.unwrap();
    let (mut attach, _) = agent.accept_player().await;
    let mut replayed = vec![0; sent.len()];
    attach.read_exact(&mut replayed).await.unwrap();
    assert_eq!(replayed, sent);

    // A piped player holds no pending place, so a fresh flood never evicts it.
    for _ in 0..8 {
        silent.push(minecraft(&relay).await);
    }
    eventually_metric(&relay, &pending("minecraft", 8)).await;
    player.write_all(b"still here").await.unwrap();
    let mut echoed = [0; 10];
    timeout(WAIT, attach.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"still here");
    for connection in &mut silent[1..8] {
        assert_dropped(connection).await;
    }
    assert_open(&mut silent[15]).await;
}

#[tokio::test]
async fn piped_players_do_not_count_against_the_pending_cap() {
    let relay = start_with(|limits| limits.minecraft_pending_per_ip = nz(1)).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut piped = Vec::new();
    for _ in 0..3 {
        let mut player = minecraft(&relay).await;
        let sent = handshake(ADDRESS_A, 2);
        player.write_all(&sent).await.unwrap();
        let (mut attach, _) = agent.accept_player().await;
        let mut replayed = vec![0; sent.len()];
        attach.read_exact(&mut replayed).await.unwrap();
        eventually_metric(&relay, &pending("minecraft", 0)).await;
        piped.push((player, attach));
    }
    let silent = minecraft(&relay).await;
    eventually_metric(&relay, &pending("minecraft", 1)).await;
    assert_dropped(&mut minecraft(&relay).await).await;

    let (player, attach) = &mut piped[0];
    player.write_all(b"still here").await.unwrap();
    let mut echoed = [0; 10];
    timeout(WAIT, attach.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"still here");
    drop(silent);
}

#[tokio::test]
async fn a_handshake_trickled_byte_by_byte_is_cut_off_after_ten_seconds() {
    let relay = start_with(|_| {}).await;
    let mut player = minecraft(&relay).await;
    let started = Instant::now();
    // A length of 100, then one byte every 500 ms: never complete, never silent for long.
    player.write_all(&[100]).await.unwrap();
    let mut buf = [0; 1];
    let closed = loop {
        tokio::select! {
            read = player.read(&mut buf) => break read,
            () = sleep(Duration::from_millis(500)) => {
                if player.write_all(&[0]).await.is_err() {
                    break Ok(0);
                }
            }
        }
    };
    assert!(matches!(closed, Ok(0) | Err(_)), "{closed:?}");
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(9_500), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
}

/// Attaches for `connection_id`; true when the relay pipes it, false when it refuses the id.
async fn attaches(agent: &Agent, connection_id: &str) -> bool {
    let mut stream = agent.attach(connection_id).await;
    let mut first = [0; 4];
    timeout(WAIT, stream.read_exact(&mut first))
        .await
        .unwrap()
        .unwrap();
    // A refusal is a control frame, whose length starts with zero bytes; a handshake never does.
    first[0] != 0
}

#[tokio::test]
async fn a_status_ping_flood_at_a_live_address_holds_at_most_the_pending_cap() {
    let relay = start_with(|limits| {
        limits.connections_per_minute = 10_000.try_into().unwrap();
        limits.minecraft_pending_per_ip = nz(100);
        limits.minecraft_pending = nz(8);
    })
    .await;
    // The agent attaches only at the end, so every routed ping waits for it.
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut pingers = Vec::new();
    let mut ids = Vec::new();
    for _ in 0..20 {
        let mut pinger = minecraft(&relay).await;
        let mut bytes = handshake(ADDRESS_A, 1);
        bytes.extend(packet(&[0]));
        pinger.write_all(&bytes).await.unwrap();
        pingers.push(pinger);
        match agent.recv().await {
            RelayMessage::Incoming { connection_id, .. } => ids.push(connection_id),
            other => panic!("expected incoming, got {other:?}"),
        }
    }
    eventually_metric(&relay, &dropped("minecraft", "evicted", 12)).await;
    eventually_metric(&relay, &pending("minecraft", 8)).await;

    // The 12 oldest were evicted and their ids forgotten; the 8 newest still wait for an attach.
    let mut attached = Vec::new();
    for id in &ids {
        attached.push(attaches(&agent, id).await);
    }
    let expected: Vec<bool> = (0..20).map(|n| n >= 12).collect();
    assert_eq!(attached, expected);
}

#[tokio::test]
async fn eviction_takes_from_the_source_holding_the_most() {
    let relay = start_dual_stack(|limits| {
        limits.minecraft_pending_per_ip = nz(100);
        limits.minecraft_pending = nz(8);
    })
    .await;
    let port = relay.relay.minecraft_addr.port();
    // The oldest pending connection overall: a slow player on IPv6 loopback, its own source.
    let mut player = connect((Ipv6Addr::LOCALHOST, port).into()).await;
    let mut bytes = handshake("nobody.play.theatronmc.com", 1);
    bytes.extend(packet(&[0]));
    let (first, rest) = bytes.split_at(3);
    player.write_all(first).await.unwrap();
    eventually_metric(&relay, &pending("minecraft", 1)).await;

    let mut flood = Vec::new();
    for _ in 0..30 {
        flood.push(connect((Ipv4Addr::LOCALHOST, port).into()).await);
    }
    eventually_metric(&relay, &dropped("minecraft", "evicted", 23)).await;
    player.write_all(rest).await.unwrap();
    let (id, status) = timeout(WAIT, read_json_packet(&mut player)).await.unwrap();
    assert_eq!(id, 0);
    assert_eq!(status["description"]["text"], OFFLINE_STATUS);
    assert_dropped(&mut flood[0]).await;
}

#[tokio::test]
async fn silent_agent_connections_are_capped_without_touching_a_ready_session() {
    let relay = start_with(|limits| limits.agent_pending_per_ip = nz(4)).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let agent_addr = relay.relay.agent_addr;
    let mut silent = Vec::new();
    for _ in 0..2 {
        silent.push(connect(agent_addr).await);
    }
    // TLS done, no first frame: still pending.
    let mut quiet_tls = Vec::new();
    for _ in 0..2 {
        quiet_tls.push(dial(agent_addr, &relay.roots).await.unwrap());
    }
    eventually_metric(&relay, &pending("agent", 4)).await;

    assert_dropped(&mut connect(agent_addr).await).await;
    assert!(dial(agent_addr, &relay.roots).await.is_err());
    metric(&relay, &dropped("agent", "per_ip", 2)).await;

    let pinging = tokio::spawn({
        let addr = relay.relay.minecraft_addr;
        async move {
            let mut pinger = TcpStream::connect(addr).await.unwrap();
            pinger.write_all(&handshake(ADDRESS_A, 1)).await.unwrap();
            pinger
        }
    });
    assert!(matches!(agent.recv().await, RelayMessage::Incoming { .. }));
    pinging.await.unwrap();
    drop((silent, quiet_tls));
    eventually_metric(&relay, &pending("agent", 0)).await;
}

#[tokio::test]
async fn a_silent_agent_connection_is_closed_after_ten_seconds() {
    let relay = start_with(|_| {}).await;
    let mut silent = connect(relay.relay.agent_addr).await;
    let started = Instant::now();
    let mut rest = Vec::new();
    timeout(Duration::from_secs(15), silent.read_to_end(&mut rest))
        .await
        .expect("the relay kept a silent agent connection")
        .ok();
    assert!(started.elapsed() >= Duration::from_millis(9_500));
    eventually_metric(&relay, &pending("agent", 0)).await;
}

#[tokio::test]
async fn a_first_frame_trickled_after_tls_is_cut_off_after_ten_seconds() {
    let relay = start_with(|_| {}).await;
    let mut stream = dial(relay.relay.agent_addr, &relay.roots).await.unwrap();
    let started = Instant::now();
    stream.write_all(&100u32.to_be_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = [0; 64];
    let closed = loop {
        tokio::select! {
            read = stream.read(&mut buf) => break read,
            () = sleep(Duration::from_millis(500)) => {
                if stream.write_all(b" ").await.is_err() || stream.flush().await.is_err() {
                    break Ok(0);
                }
            }
        }
    };
    assert!(matches!(closed, Ok(0) | Err(_)), "{closed:?}");
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(9_500), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
}

#[tokio::test]
async fn a_renew_flood_is_paced_and_the_session_survives() {
    let relay = start_with(|_| {}).await;
    let agent = Agent::ready(&relay, valid_token("server_a")).await;
    let (mut reader, mut writer) = tokio::io::split(agent.control);
    let flooding = tokio::spawn(async move {
        let renew = AgentMessage::Renew {
            token: valid_token("server_a").to_string(),
        };
        for _ in 0..200 {
            if write_frame(&mut writer, &renew).await.is_err() {
                break;
            }
        }
        writer
    });

    let window = Instant::now() + Duration::from_secs(2);
    let mut renewed = 0;
    while let Ok(frame) =
        tokio::time::timeout_at(window.into(), read_frame::<RelayMessage>(&mut reader)).await
    {
        assert!(matches!(frame.unwrap(), RelayMessage::Renewed { .. }));
        renewed += 1;
    }
    // A burst of 20, then two a second; a slow machine may answer fewer.
    assert!(
        (1..=26).contains(&renewed),
        "{renewed} renewals answered in 2 s"
    );

    flooding.abort();
    let pinging = tokio::spawn({
        let addr = relay.relay.minecraft_addr;
        async move {
            let mut pinger = TcpStream::connect(addr).await.unwrap();
            pinger.write_all(&handshake(ADDRESS_A, 1)).await.unwrap();
            pinger
        }
    });
    let started = Instant::now();
    loop {
        let frame = timeout(
            Duration::from_secs(15),
            read_frame::<RelayMessage>(&mut reader),
        )
        .await
        .expect("the session went quiet")
        .unwrap();
        match frame {
            RelayMessage::Renewed { .. } | RelayMessage::Ping => {}
            RelayMessage::Incoming { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(15));
    }
    pinging.await.unwrap();
}

#[tokio::test]
async fn an_agent_that_never_reads_holds_back_its_player_instead_of_filling_memory() {
    let relay = start_with(|limits| limits.mbit_per_address = 100_000.0).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut player = minecraft(&relay).await;
    let mut sent = handshake(ADDRESS_A, 2);
    sent.extend(login_start());
    player.write_all(&sent).await.unwrap();
    let (_never_read, _) = agent.accept_player().await;

    let chunk = vec![7; 64 * 1024];
    let mut written = 0usize;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match timeout(Duration::from_millis(200), player.write(&chunk)).await {
            Ok(Ok(n)) => written += n,
            Ok(Err(e)) => panic!("{e}"),
            Err(_) => {}
        }
    }
    // Socket buffers on both sides of the relay, never the whole stream.
    assert!(written < 64 * 1024 * 1024, "{written} bytes accepted");
    assert!(
        http_get(relay.relay.ops_addr, "/healthz")
            .await
            .ends_with("ok")
    );
}

#[tokio::test]
async fn a_bedrock_flood_from_many_ports_of_one_ip_opens_only_its_flow_budget() {
    let relay = start_with(|_| {}).await;
    let mut agent = Agent::ready(&relay, &bedrock_token(relay.bedrock_port)).await;
    let target: SocketAddr = ([127, 0, 0, 1], relay.bedrock_port).into();
    let mut sockets = Vec::new();
    for _ in 0..100 {
        sockets.push(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    }
    let mut ping = vec![0x01];
    ping.extend(0x3c6e_u64.to_be_bytes());
    ping.extend([
        0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56,
        0x78,
    ]);
    ping.extend(7_u64.to_be_bytes());
    for _ in 0..5 {
        for socket in &sockets {
            socket.send_to(&ping, target).await.unwrap();
        }
    }

    // bedrock_flows_per_minute is 30 by default.
    for _ in 0..30 {
        assert!(matches!(agent.recv().await, RelayMessage::Incoming { .. }));
    }
    let more = timeout(SILENCE, read_frame::<RelayMessage>(&mut agent.control)).await;
    assert!(more.is_err(), "unexpected {more:?}");
    metric(&relay, "relay_bedrock_flows_active 30").await;
    let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
    let limited: u64 = metrics
        .lines()
        .find_map(|l| l.strip_prefix("relay_bedrock_refusals_total{reason=\"rate_limited\"} "))
        .unwrap()
        .parse()
        .unwrap();
    assert!(limited > 0 && limited + 30 <= 500, "{limited}");
}

#[tokio::test]
async fn a_full_agent_listener_evicts_its_oldest_pending_connection_for_an_attach() {
    let relay = start_with(|limits| {
        limits.agent_pending_per_ip = nz(100);
        limits.agent_pending = nz(4);
    })
    .await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut silent = Vec::new();
    for _ in 0..4 {
        silent.push(connect(relay.relay.agent_addr).await);
        eventually_metric(&relay, &pending("agent", silent.len())).await;
    }

    let mut player = minecraft(&relay).await;
    let sent = handshake(ADDRESS_A, 2);
    player.write_all(&sent).await.unwrap();
    let (mut attach, _) = agent.accept_player().await;
    let mut replayed = vec![0; sent.len()];
    timeout(WAIT, attach.read_exact(&mut replayed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replayed, sent);
    assert_dropped(&mut silent[0]).await;
    assert_open(&mut silent[3]).await;
    metric(&relay, &dropped("agent", "evicted", 1)).await;
}

#[tokio::test]
async fn a_flood_of_unknown_connection_ids_is_refused_and_holds_nothing() {
    let relay = start_with(|_| {}).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    for n in 0..200u32 {
        assert!(!attaches(&agent, &format!("{n:032x}")).await);
    }
    eventually_metric(&relay, &pending("agent", 0)).await;

    let mut player = minecraft(&relay).await;
    player.write_all(&handshake(ADDRESS_A, 1)).await.unwrap();
    assert!(matches!(agent.recv().await, RelayMessage::Incoming { .. }));
}

#[tokio::test]
async fn a_pipe_whose_agent_stopped_reading_ends_within_the_close_timeout() {
    let relay = start_with(|limits| limits.mbit_per_address = 100_000.0).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut player = minecraft(&relay).await;
    let mut sent = handshake(ADDRESS_A, 2);
    sent.extend(login_start());
    player.write_all(&sent).await.unwrap();
    let (mut never_read, _) = agent.accept_player().await;
    metric(&relay, "relay_players_active 1").await;

    // Fill every buffer between the player and the agent.
    let chunk = vec![7; 64 * 1024];
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        let _ = timeout(Duration::from_millis(100), player.write(&chunk)).await;
    }
    drop(player);
    // The second write to the closed player fails; the relay then has to close the attach over
    // TLS with its send buffer full.
    for _ in 0..5 {
        never_read.write_all(b"to nobody").await.unwrap();
        never_read.flush().await.unwrap();
        sleep(Duration::from_millis(100)).await;
    }

    let started = Instant::now();
    loop {
        let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
        if metrics.lines().any(|l| l == "relay_players_active 0") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the pipe outlived its close timeout"
        );
        sleep(Duration::from_millis(200)).await;
    }
}

#[test]
fn a_pending_cap_of_zero_is_a_config_error() {
    let config = |limits: &str| {
        toml::from_str::<theatron_relay::config::Config>(&format!(
            "[tls]\ncert = \"c\"\nkey = \"k\"\n[token]\npublic_key = \"e\"\nissuer = \"i\"\n[limits]\n{limits}\n"
        ))
    };
    assert!(config("minecraft_pending = 1").is_ok());
    for key in [
        "minecraft_pending_per_ip",
        "minecraft_pending",
        "agent_pending_per_ip",
        "agent_pending",
    ] {
        assert!(config(&format!("{key} = 0")).is_err(), "{key}");
    }
}
