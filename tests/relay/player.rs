use std::time::{Duration, Instant};

use theatron_relay::contract::{CloseReason, RelayMessage, read_frame};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use crate::support::{
    ADDRESS_A, Agent, WAIT, handshake, http_get, login_start, minecraft, packet, read_json_packet,
    refused_login, start, start_with, status, string, token_expiring_in, valid_token,
};

const OFFLINE_STATUS: &str = "This Theatron server is offline";
const OFFLINE_LOGIN: &str = "This Theatron server isn't online right now.";

#[tokio::test]
async fn an_unknown_address_is_answered_as_offline() {
    let relay = start().await;
    assert_eq!(
        status(&relay, "nobody.play.theatronmc.com").await,
        OFFLINE_STATUS
    );
    assert_eq!(
        refused_login(&relay, "nobody.play.theatronmc.com").await,
        OFFLINE_LOGIN
    );
}

#[tokio::test]
async fn a_refused_client_that_goes_silent_is_closed() {
    let relay = start().await;
    let mut player = minecraft(&relay).await;
    player
        .write_all(&handshake("nobody.play.theatronmc.com", 1))
        .await
        .unwrap();

    let mut rest = Vec::new();
    let read = timeout(Duration::from_secs(15), player.read_to_end(&mut rest)).await;

    assert!(read.is_ok(), "the relay kept a silent client open");
}

#[tokio::test]
async fn a_legacy_ping_gets_the_theatron_legacy_answer() {
    let relay = start().await;
    let mut player = minecraft(&relay).await;
    player.write_all(&[0xFE, 0x01, 0xFA]).await.unwrap();
    let mut answer = Vec::new();
    timeout(WAIT, player.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer[0], 0xFF);
    let units: Vec<u16> = answer[3..]
        .chunks(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    let text = String::from_utf16(&units).unwrap();
    assert_eq!(
        usize::from(u16::from_be_bytes([answer[1], answer[2]])),
        units.len()
    );
    assert!(text.starts_with("§1\0"), "{text:?}");
    assert!(text.contains("Theatron"), "{text:?}");
}

#[tokio::test]
async fn a_player_reaches_the_agent_with_its_handshake_replayed() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut player = minecraft(&relay).await;
    let player_port = player.local_addr().unwrap().port();
    let mut sent = handshake("9T4WPZAXQT.play.theatronmc.com\0FML3\0", 2);
    sent.extend(login_start());
    player.write_all(&sent).await.unwrap();

    let (mut piped, incoming) = agent.accept_player().await;
    let RelayMessage::Incoming {
        connection_id,
        client_address,
        client_port,
        transport,
    } = incoming
    else {
        unreachable!()
    };
    assert_eq!(transport, None, "a Java player carries no transport");
    assert_eq!(connection_id.len(), 32);
    assert!(
        connection_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(client_address, "127.0.0.1");
    assert_eq!(client_port, player_port);

    let mut received = vec![0; sent.len()];
    timeout(WAIT, piped.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, sent);
    piped.write_all(b"from paper").await.unwrap();
    piped.flush().await.unwrap();
    let mut reply = [0; 10];
    timeout(WAIT, player.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&reply, b"from paper");

    let mut reused = agent.attach(&connection_id).await;
    let answer: RelayMessage = read_frame(&mut reused).await.unwrap();
    assert_eq!(
        answer,
        RelayMessage::Closed {
            reason: CloseReason::Protocol
        }
    );
}

#[tokio::test]
async fn connections_are_rate_limited_per_source_ip() {
    let relay = start_with(|limits| limits.connections_per_minute = 2.try_into().unwrap()).await;
    let unknown = "nobody.play.theatronmc.com";
    assert_eq!(status(&relay, unknown).await, OFFLINE_STATUS);
    assert_eq!(status(&relay, unknown).await, OFFLINE_STATUS);
    let limited_status = status(&relay, unknown).await;
    assert_ne!(limited_status, OFFLINE_STATUS);
    let limited_login = refused_login(&relay, unknown).await;
    assert_ne!(limited_login, OFFLINE_LOGIN);
    assert_ne!(limited_login, limited_status);
}

#[tokio::test]
async fn the_player_cap_refuses_logins_but_lets_status_through() {
    let relay = start_with(|limits| limits.players_per_address = 1).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut first = minecraft(&relay).await;
    first.write_all(&handshake(ADDRESS_A, 2)).await.unwrap();
    let (_piped, _) = agent.accept_player().await;

    assert_eq!(
        refused_login(&relay, ADDRESS_A).await,
        "This Theatron server is full."
    );

    let mut pinger = minecraft(&relay).await;
    pinger.write_all(&handshake(ADDRESS_A, 1)).await.unwrap();
    assert!(matches!(agent.recv().await, RelayMessage::Incoming { .. }));
}

#[tokio::test]
async fn a_player_the_agent_never_attaches_is_answered_as_offline() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let started = Instant::now();
    let login = tokio::spawn(async move { refused_login(&relay, ADDRESS_A).await });
    assert!(matches!(agent.recv().await, RelayMessage::Incoming { .. }));
    assert_eq!(login.await.unwrap(), OFFLINE_LOGIN);
    assert!(started.elapsed() >= Duration::from_secs(10));
}

#[tokio::test]
async fn bandwidth_is_shaped_across_all_pipes_of_an_address() {
    let relay = start_with(|limits| limits.mbit_per_address = 0.8).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let per_player = 150_000;
    let mut players = Vec::new();
    for _ in 0..2 {
        let mut player = minecraft(&relay).await;
        let sent = handshake(ADDRESS_A, 1);
        player.write_all(&sent).await.unwrap();
        let (mut piped, _) = agent.accept_player().await;
        let mut replayed = vec![0; sent.len()];
        piped.read_exact(&mut replayed).await.unwrap();
        players.push((player, piped));
    }
    let started = Instant::now();
    let transfers = players.into_iter().map(|(mut player, mut piped)| {
        tokio::spawn(async move {
            let writing = async {
                piped.write_all(&vec![7; per_player]).await.unwrap();
                piped.flush().await.unwrap();
            };
            let mut received = vec![0; per_player];
            let (_, read) = tokio::join!(writing, player.read_exact(&mut received));
            read.unwrap();
            piped
        })
    });
    for transfer in transfers.collect::<Vec<_>>() {
        timeout(Duration::from_secs(20), transfer)
            .await
            .unwrap()
            .unwrap();
    }
    // 300 kB at 100 kB/s with a 10 kB burst cannot finish in under 2.9 s.
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(2_800), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(6), "{elapsed:?}");
}

#[tokio::test]
async fn an_expired_route_keeps_its_established_pipe() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, &token_expiring_in(2)).await;
    let mut player = minecraft(&relay).await;
    let sent = handshake(ADDRESS_A, 2);
    player.write_all(&sent).await.unwrap();
    let (mut piped, _) = agent.accept_player().await;
    let mut replayed = vec![0; sent.len()];
    piped.read_exact(&mut replayed).await.unwrap();

    assert_eq!(
        agent.recv().await,
        RelayMessage::Closed {
            reason: CloseReason::Expired
        }
    );
    agent.assert_closed().await;

    player.write_all(b"still here").await.unwrap();
    let mut echoed = [0; 10];
    timeout(WAIT, piped.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"still here");
    assert_eq!(status(&relay, ADDRESS_A).await, OFFLINE_STATUS);
}

#[tokio::test]
async fn ops_serves_health_and_metrics() {
    let relay = start().await;
    let _agent = Agent::ready(&relay, valid_token("server_a")).await;
    status(&relay, "nobody.play.theatronmc.com").await;

    assert!(
        http_get(relay.relay.ops_addr, "/healthz")
            .await
            .ends_with("ok")
    );
    let metrics = http_get(relay.relay.ops_addr, "/metrics").await;
    for line in [
        "relay_public_addresses_active 1",
        "relay_players_active 0",
        "relay_bytes_total{direction=\"player_to_agent\"} 0",
        "relay_refusals_total{reason=\"offline\"} 1",
        "relay_agent_sessions_total{outcome=\"ready\"} 1",
    ] {
        assert!(
            metrics.lines().any(|l| l == line),
            "{line} missing:\n{metrics}"
        );
    }
}

#[tokio::test]
async fn a_status_ping_is_piped_through_to_an_online_address() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut pinger = minecraft(&relay).await;
    let mut sent = handshake(ADDRESS_A, 1);
    sent.extend(packet(&[0]));
    pinger.write_all(&sent).await.unwrap();
    let (mut piped, _) = agent.accept_player().await;
    let mut received = vec![0; sent.len()];
    piped.read_exact(&mut received).await.unwrap();
    assert_eq!(received, sent);

    let mut body = vec![0];
    let json = r#"{"description":{"text":"Paper"}}"#;
    string(json, &mut body);
    piped.write_all(&packet(&body)).await.unwrap();
    piped.flush().await.unwrap();
    let (id, status) = timeout(WAIT, read_json_packet(&mut pinger)).await.unwrap();
    assert_eq!(
        (id, status["description"]["text"].as_str()),
        (0, Some("Paper"))
    );
}
