//! Characterization of the Minecraft listener's byte-level behaviour: what a player sends, and
//! exactly what the relay writes back (or that it writes nothing and closes). Several of these
//! pin surprising behaviour on purpose; each is marked.

use std::{num::NonZeroU32, time::Duration};

use theatron_relay::contract::RelayMessage;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

use crate::support::{
    ADDRESS_A, Agent, TestRelay, WAIT, handshake, login_start, minecraft, packet, start_with,
    valid_token, varint,
};

const UNKNOWN: &str = "nobody.play.theatronmc.com";
const PING: [u8; 9] = [1, 1, 2, 3, 4, 5, 6, 7, 8];

const STATUS_JSON: &str = r#"{"description":{"text":"This Theatron server is offline"},"players":{"max":0,"online":0},"version":{"name":"Theatron","protocol":-1}}"#;
const LOGIN_JSON: &str = r#"{"text":"This Theatron server isn't online right now."}"#;

async fn relay() -> TestRelay {
    start_with(|limits| limits.connections_per_minute = NonZeroU32::new(10_000).unwrap()).await
}

fn frame(body: &[u8]) -> Vec<u8> {
    packet(body)
}

fn json_frame(json: &str) -> Vec<u8> {
    let mut body = vec![0];
    varint(json.len() as i32, &mut body);
    body.extend_from_slice(json.as_bytes());
    frame(&body)
}

fn status_frame() -> Vec<u8> {
    json_frame(STATUS_JSON)
}

fn pong_frame() -> Vec<u8> {
    frame(&PING)
}

fn status_request() -> Vec<u8> {
    packet(&[0])
}

fn ping_request() -> Vec<u8> {
    packet(&PING)
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// A handshake with every field spelled out, so a test can break exactly one of them.
fn raw_handshake(
    id: u8,
    address: &[u8],
    declared_len: i32,
    next_state: &[u8],
    pad: usize,
) -> Vec<u8> {
    let mut body = vec![id];
    varint(772, &mut body);
    varint(declared_len, &mut body);
    body.extend_from_slice(address);
    body.extend_from_slice(&25565u16.to_be_bytes());
    body.extend_from_slice(next_state);
    body.extend(vec![0u8; pad]);
    packet(&body)
}

fn handshake_body_len(address: &str) -> usize {
    handshake(address, 1).len() - 1
}

/// Reads until the relay closes, whatever it wrote before.
async fn drain(player: &mut TcpStream) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match timeout(WAIT, player.read(&mut buf)).await {
            Ok(Ok(0) | Err(_)) => return out,
            Ok(Ok(n)) => out.extend_from_slice(&buf[..n]),
            Err(_) => panic!("relay kept the connection open after {out:?}"),
        }
    }
}

/// Sends `bytes`, half-closes, and returns everything the relay wrote before it closed.
async fn talk(relay: &TestRelay, bytes: &[u8]) -> Vec<u8> {
    let mut player = minecraft(relay).await;
    let _ = player.write_all(bytes).await;
    let _ = player.shutdown().await;
    drain(&mut player).await
}

#[tokio::test]
async fn status_refusal_writes_the_status_frame_then_the_pong() {
    let relay = relay().await;
    let sent = concat(&[&handshake(UNKNOWN, 1), &status_request(), &ping_request()]);

    let got = talk(&relay, &sent).await;

    let mut expected = vec![136, 1, 0, 133, 1];
    expected.extend_from_slice(STATUS_JSON.as_bytes());
    expected.extend_from_slice(&[9, 1, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(got, expected);
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));
    assert_eq!(
        String::from_utf8(got[5..5 + STATUS_JSON.len()].to_vec()).unwrap(),
        STATUS_JSON,
        "keys are alphabetical: description, players, version"
    );
}

#[tokio::test]
async fn the_pong_echoes_any_eight_payload_bytes() {
    let relay = relay().await;
    let payload = [0xFF, 0, 0x80, 0x7F, 1, 2, 3, 4];
    let mut ping = vec![1];
    ping.extend_from_slice(&payload);

    let got = talk(
        &relay,
        &concat(&[&handshake(UNKNOWN, 1), &status_request(), &packet(&ping)]),
    )
    .await;

    let mut expected = status_frame();
    expected.extend_from_slice(&[9, 1, 0xFF, 0, 0x80, 0x7F, 1, 2, 3, 4]);
    assert_eq!(got, expected);
}

#[tokio::test]
async fn login_refusal_is_a_disconnect_frame_for_login_and_transfer() {
    let relay = relay().await;
    let mut expected = vec![57, 0, 55];
    expected.extend_from_slice(LOGIN_JSON.as_bytes());
    assert_eq!(expected, json_frame(LOGIN_JSON));
    assert_eq!(expected.len(), 58);

    for next_state in [2, 3] {
        let got = talk(
            &relay,
            &concat(&[&handshake(UNKNOWN, next_state), &login_start()]),
        )
        .await;
        assert_eq!(got, expected, "next_state {next_state}");
    }
}

#[tokio::test]
async fn login_refusal_does_not_look_at_the_login_start_contents() {
    let relay = relay().await;
    // A one-byte frame of garbage is as good as a login start.
    let got = talk(&relay, &concat(&[&handshake(UNKNOWN, 2), &packet(&[0xAB])])).await;
    assert_eq!(got, json_frame(LOGIN_JSON));
    // An empty frame too.
    let got = talk(&relay, &concat(&[&handshake(UNKNOWN, 2), &packet(&[])])).await;
    assert_eq!(got, json_frame(LOGIN_JSON));
}

#[tokio::test]
async fn login_start_up_to_128_bytes_is_refused_politely_and_129_is_dropped() {
    let relay = relay().await;
    let body = |len: usize| {
        let mut body = vec![0];
        body.extend(vec![b'x'; len - 1]);
        packet(&body)
    };

    let got = talk(&relay, &concat(&[&handshake(UNKNOWN, 2), &body(128)])).await;
    assert_eq!(got, json_frame(LOGIN_JSON));

    let got = talk(&relay, &concat(&[&handshake(UNKNOWN, 2), &body(129)])).await;
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn a_login_without_a_login_start_frame_is_closed_silently() {
    let relay = relay().await;
    let got = talk(&relay, &handshake(UNKNOWN, 2)).await;
    assert!(got.is_empty(), "{got:?}");
    let got = talk(&relay, &concat(&[&handshake(UNKNOWN, 3), &[5, 0]])).await;
    assert!(got.is_empty(), "truncated login start: {got:?}");
}

fn legacy_answer() -> Vec<u8> {
    let text = "\u{a7}1\x0099\x00Theatron\x00Theatron needs Minecraft 1.7 or later.\x000\x000";
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = vec![0xFF, 0, units.len() as u8];
    out.extend(units.iter().flat_map(|unit| unit.to_be_bytes()));
    out
}

#[tokio::test]
async fn legacy_ping_gets_the_exact_kick_packet() {
    let relay = relay().await;
    let got = talk(&relay, &[0xFE, 0x01, 0xFA]).await;
    assert_eq!(got.len(), 117);
    assert_eq!(got[..9], [0xFF, 0, 57, 0, 0xA7, 0, 0x31, 0, 0]);
    assert_eq!(got, legacy_answer());
}

#[tokio::test]
async fn a_254_byte_frame_starting_with_fa_is_taken_for_a_legacy_ping() {
    let relay = relay().await;
    // Surprising: any VarInt-254 frame whose first byte is 0xFA gets the legacy answer.
    let got = talk(&relay, &packet(&[0xFA; 254])).await;
    assert_eq!(got, legacy_answer());
    let got = talk(&relay, &packet(&[0xFB; 254])).await;
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn truncated_or_wrong_legacy_pings_are_closed_without_a_byte() {
    let relay = relay().await;
    for sent in [
        &[0xFE][..],
        &[0xFE, 0x01],
        &[0xFE, 0x01, 0x00, 5, 5, 5],
        &[0xFE, 0x01, 0xFB, 0xFA],
        &[0xFE, 0x00, 0xFA],
        &[0xFA],
    ] {
        let got = talk(&relay, sent).await;
        assert!(got.is_empty(), "{sent:?} -> {got:?}");
    }
}

#[tokio::test]
async fn legacy_ping_arriving_byte_by_byte_is_answered() {
    let relay = relay().await;
    let mut player = minecraft(&relay).await;
    for byte in [0xFE, 0x01, 0xFA] {
        player.write_all(&[byte]).await.unwrap();
        sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(drain(&mut player).await, legacy_answer());
}

#[tokio::test]
async fn a_handshake_body_of_512_bytes_is_answered_and_513_is_dropped() {
    let relay = relay().await;
    let base = handshake_body_len(UNKNOWN);
    for (body_len, answered) in [(512, true), (513, false), (511, true)] {
        let hs = raw_handshake(
            0,
            UNKNOWN.as_bytes(),
            UNKNOWN.len() as i32,
            &[1],
            body_len - base,
        );
        assert_eq!(hs.len(), body_len + 2, "two length bytes at this size");
        let got = talk(&relay, &concat(&[&hs, &status_request(), &ping_request()])).await;
        if answered {
            assert_eq!(got, concat(&[&status_frame(), &pong_frame()]), "{body_len}");
        } else {
            assert!(got.is_empty(), "{body_len}: {got:?}");
        }
    }
}

#[tokio::test]
async fn a_handshake_of_exactly_254_bytes_is_read_normally() {
    let relay = relay().await;
    // 254 is the one length with a special case (the legacy-ping probe): a zero id byte follows.
    let base = handshake_body_len(UNKNOWN);
    let hs = raw_handshake(
        0,
        UNKNOWN.as_bytes(),
        UNKNOWN.len() as i32,
        &[1],
        254 - base,
    );
    let got = talk(&relay, &concat(&[&hs, &status_request(), &ping_request()])).await;
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));
}

#[tokio::test]
async fn malformed_length_prefixes_are_closed_without_a_byte() {
    let relay = relay().await;
    let tail = concat(&[&handshake(UNKNOWN, 1), &status_request(), &ping_request()]);
    let cases: [(&str, &[u8]); 7] = [
        ("five continuation bytes", &[0x80, 0x80, 0x80, 0x80, 0x80]),
        (
            "five continuation bytes then end",
            &[0x80, 0x80, 0x80, 0x80, 0x80, 0x00],
        ),
        (
            "five bytes, last still continuing",
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F],
        ),
        ("minus one", &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
        ("i32 min", &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ("zero length", &[0x00]),
        ("length with nothing after it", &[0x21]),
    ];
    for (name, prefix) in cases {
        let got = talk(&relay, &concat(&[prefix, &tail])).await;
        assert!(got.is_empty(), "{name}: {got:?}");
    }
}

#[tokio::test]
async fn an_oversized_but_valid_length_is_closed_without_a_byte() {
    let relay = relay().await;
    let mut huge = Vec::new();
    varint(2_000_000, &mut huge);
    let got = talk(&relay, &huge).await;
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn a_five_byte_length_that_fits_i32_is_still_just_too_large() {
    let relay = relay().await;
    // 0x80 0x80 0x80 0x80 0x01 = 2^28, five bytes but well formed.
    let got = talk(&relay, &[0x80, 0x80, 0x80, 0x80, 0x01]).await;
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn handshakes_that_are_not_status_login_or_transfer_are_closed_without_a_byte() {
    let relay = relay().await;
    let address = UNKNOWN.as_bytes();
    let len = address.len() as i32;
    let tail = concat(&[&status_request(), &ping_request(), &login_start()]);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("packet id 1", raw_handshake(1, address, len, &[1], 0)),
        ("packet id 0x7F", raw_handshake(0x7F, address, len, &[1], 0)),
        ("next_state 0", raw_handshake(0, address, len, &[0], 0)),
        ("next_state 4", raw_handshake(0, address, len, &[4], 0)),
        ("next_state 5", raw_handshake(0, address, len, &[5], 0)),
        (
            "next_state -1",
            raw_handshake(0, address, len, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], 0),
        ),
        ("next_state missing", {
            let mut body = vec![0];
            varint(772, &mut body);
            varint(len, &mut body);
            body.extend_from_slice(address);
            body.extend_from_slice(&25565u16.to_be_bytes());
            packet(&body)
        }),
        ("port missing", {
            let mut body = vec![0];
            varint(772, &mut body);
            varint(len, &mut body);
            body.extend_from_slice(address);
            packet(&body)
        }),
    ];
    for (name, hs) in cases {
        let got = talk(&relay, &concat(&[&hs, &tail])).await;
        assert!(got.is_empty(), "{name}: {got:?}");
    }
}

#[tokio::test]
async fn a_non_canonical_next_state_varint_is_accepted() {
    let relay = relay().await;
    let hs = raw_handshake(
        0,
        UNKNOWN.as_bytes(),
        UNKNOWN.len() as i32,
        &[0x81, 0x00],
        0,
    );
    let got = talk(&relay, &concat(&[&hs, &status_request(), &ping_request()])).await;
    // Surprising: 0x81 0x00 is a padded 1 and is read as status.
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));
}

#[tokio::test]
async fn bytes_after_next_state_inside_the_frame_are_ignored() {
    let relay = relay().await;
    let hs = raw_handshake(0, UNKNOWN.as_bytes(), UNKNOWN.len() as i32, &[1], 7);
    let got = talk(&relay, &concat(&[&hs, &status_request(), &ping_request()])).await;
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));
}

#[tokio::test]
async fn server_address_strings_that_do_not_fit_the_packet_are_closed() {
    let relay = relay().await;
    let a = UNKNOWN.as_bytes();
    let tail = concat(&[&status_request(), &ping_request()]);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "declared longer than the packet",
            raw_handshake(0, a, a.len() as i32 + 5, &[1], 0),
        ),
        (
            "declared one too long",
            raw_handshake(0, a, a.len() as i32 + 1, &[1], 0),
        ),
        ("negative length", raw_handshake(0, a, -1, &[1], 0)),
        ("over 32767*3", raw_handshake(0, a, 98_302, &[1], 0)),
        ("invalid utf-8", raw_handshake(0, &[0xFF, 0xFE], 2, &[1], 0)),
    ];
    for (name, hs) in cases {
        let got = talk(&relay, &concat(&[&hs, &tail])).await;
        assert!(got.is_empty(), "{name}: {got:?}");
    }
}

#[tokio::test]
async fn an_empty_server_address_is_answered_as_offline() {
    let relay = relay().await;
    let hs = raw_handshake(0, b"", 0, &[1], 0);
    let got = talk(&relay, &concat(&[&hs, &status_request(), &ping_request()])).await;
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));
}

#[tokio::test]
async fn status_flow_errors_leave_exactly_the_bytes_written_so_far() {
    let relay = relay().await;
    let hs = handshake(UNKNOWN, 1);
    let bad = |len: usize, first: u8| {
        let mut body = vec![first];
        body.extend(vec![0u8; len - 1]);
        packet(&body)
    };

    // The status request frame is limited to 1 byte, and its id must be 0: nothing is written.
    for (name, request) in [
        ("request of length 2", bad(2, 0)),
        ("request id 1", packet(&[1])),
        ("request id 2", packet(&[2])),
        ("empty request", packet(&[])),
    ] {
        let got = talk(&relay, &concat(&[&hs, &request, &ping_request()])).await;
        assert!(got.is_empty(), "{name}: {got:?}");
    }

    // The status frame goes out before the ping is read; a bad ping then gets no pong.
    let ping_with = |body: &[u8]| packet(body);
    for (name, ping) in [
        ("ping id 2", ping_with(&[2, 1, 2, 3, 4, 5, 6, 7, 8])),
        (
            "ping of length 10",
            ping_with(&[1, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        ),
        ("ping of length 8", ping_with(&[1, 1, 2, 3, 4, 5, 6, 7])),
        ("ping of length 1", ping_with(&[1])),
        ("empty ping", ping_with(&[])),
        ("ping truncated on the wire", vec![9, 1, 1, 2, 3]),
        ("no ping at all", vec![]),
    ] {
        // Read the status frame before sending the bad ping: closing on unread bytes can reset
        // the connection and discard what the player has not read yet.
        let mut player = minecraft(&relay).await;
        player
            .write_all(&concat(&[&hs, &status_request()]))
            .await
            .unwrap();
        let mut status = vec![0; status_frame().len()];
        timeout(WAIT, player.read_exact(&mut status))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status, status_frame(), "{name}");
        let _ = player.write_all(&ping).await;
        let _ = player.shutdown().await;
        assert!(drain(&mut player).await.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn a_ping_with_an_all_zero_payload_is_echoed_in_a_nine_byte_pong() {
    let relay = relay().await;
    let got = talk(
        &relay,
        &concat(&[
            &handshake(UNKNOWN, 1),
            &status_request(),
            &packet(&[1, 0, 0, 0, 0, 0, 0, 0, 0]),
        ]),
    )
    .await;
    assert_eq!(
        got,
        concat(&[&status_frame(), &[9, 1, 0, 0, 0, 0, 0, 0, 0, 0]])
    );
}

#[tokio::test]
async fn a_handshake_delivered_one_byte_at_a_time_is_answered_identically() {
    let relay = relay().await;
    let sent = concat(&[&handshake(UNKNOWN, 1), &status_request(), &ping_request()]);
    let mut player = minecraft(&relay).await;
    for byte in &sent {
        player.write_all(&[*byte]).await.unwrap();
        player.flush().await.unwrap();
        sleep(Duration::from_millis(5)).await;
    }
    let got = {
        let mut out = vec![0; status_frame().len() + pong_frame().len()];
        timeout(WAIT, player.read_exact(&mut out))
            .await
            .unwrap()
            .unwrap();
        out
    };
    assert_eq!(got, concat(&[&status_frame(), &pong_frame()]));

    let mut player = minecraft(&relay).await;
    for byte in concat(&[&handshake(UNKNOWN, 2), &login_start()]) {
        player.write_all(&[byte]).await.unwrap();
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(drain(&mut player).await, json_frame(LOGIN_JSON));
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// The agent was told about a player; carries what it then received from the relay.
    Routed(Vec<u8>),
    /// The relay answered in place of a server, with exactly the offline status frame.
    Offline,
    /// The relay closed without writing a byte.
    Closed,
}

/// Sends `handshake` plus a status request and reports where it went.
async fn outcome(relay: &TestRelay, agent: &mut Agent, handshake: &[u8]) -> Outcome {
    let mut player = minecraft(relay).await;
    let sent = concat(&[handshake, &status_request()]);
    player.write_all(&sent).await.unwrap();
    let mut first = [0u8; 1];
    tokio::select! {
        read = player.read(&mut first) => match read {
            Ok(0) | Err(_) => Outcome::Closed,
            Ok(_) => {
                let expected = status_frame();
                let mut rest = vec![0; expected.len() - 1];
                timeout(WAIT, player.read_exact(&mut rest)).await.unwrap().unwrap();
                assert_eq!([&first[..], &rest[..]].concat(), expected);
                Outcome::Offline
            }
        },
        message = agent.recv() => {
            let RelayMessage::Incoming { connection_id, .. } = message else {
                panic!("{message:?}")
            };
            let mut piped = agent.attach(&connection_id).await;
            let mut got = vec![0; sent.len()];
            timeout(WAIT, piped.read_exact(&mut got)).await.unwrap().unwrap();
            Outcome::Routed(got)
        }
    }
}

fn fullwidth(address: &str) -> String {
    address
        .chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0xFF10 + (c as u32 - '0' as u32)).unwrap(),
            'a'..='z' => char::from_u32(0xFF41 + (c as u32 - 'a' as u32)).unwrap(),
            '.' => '\u{FF0E}',
            other => other,
        })
        .collect()
}

#[tokio::test]
async fn hostnames_are_normalised_before_routing() {
    let relay = relay().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;

    let routed: Vec<(&str, String)> = vec![
        ("exact", ADDRESS_A.to_string()),
        ("uppercase", ADDRESS_A.to_uppercase()),
        ("mixed case", "9T4wpzAXqt.Play.TheatronMC.com".to_string()),
        // The agent still gets the address exactly as the player typed it.
        ("fullwidth forms", fullwidth(ADDRESS_A)),
        ("forge FML", format!("{ADDRESS_A}\0FML\0")),
        ("forge FML2", format!("{ADDRESS_A}\0FML2\0")),
        ("forge FML3", format!("{ADDRESS_A}\0FML3\0")),
        // Surprising: invisible/ignorable characters are mapped away by the IDNA step.
        (
            "soft hyphen inside a label",
            "9t4wpzaxqt\u{ad}.play.theatronmc.com".to_string(),
        ),
        (
            "ideographic full stop as dot",
            "9t4wpzaxqt\u{3002}play.theatronmc.com".to_string(),
        ),
    ];
    for (name, address) in routed {
        let sent = handshake(&address, 1);
        let got = outcome(&relay, &mut agent, &sent).await;
        assert_eq!(
            got,
            Outcome::Routed(concat(&[&sent, &status_request()])),
            "{name}"
        );
    }

    let offline: Vec<(&str, String)> = vec![
        ("doubled FML suffix", format!("{ADDRESS_A}\0FML\0\0FML\0")),
        ("FML then FML3", format!("{ADDRESS_A}\0FML\0\0FML3\0")),
        ("only a suffix", "\0FML\0".to_string()),
        ("trailing dot", format!("{ADDRESS_A}.")),
        ("trailing space", format!("{ADDRESS_A} ")),
        (
            "nul inside the host",
            "9t4wpzaxqt\0.play.theatronmc.com".to_string(),
        ),
        (
            "zero width joiner",
            "9t4wpzaxqt\u{200d}.play.theatronmc.com".to_string(),
        ),
        ("bad host!", "bad host!".to_string()),
        ("a..b", "a..b".to_string()),
        ("empty", String::new()),
        ("underscore", "under_score.x".to_string()),
        ("label of 64", format!("{}.x", "a".repeat(64))),
        ("ip literal", "127.0.0.1".to_string()),
        ("unregistered", UNKNOWN.to_string()),
    ];
    for (name, address) in offline {
        let got = outcome(&relay, &mut agent, &handshake(&address, 1)).await;
        // Invalid hosts are not closed on: they are answered like any unknown address.
        assert_eq!(got, Outcome::Offline, "{name}");
    }
}

#[tokio::test]
async fn the_agent_receives_the_handshake_exactly_as_sent_then_the_rest_of_the_stream() {
    let relay = relay().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;

    let address = format!("{}\0FML2\0", ADDRESS_A.to_uppercase());
    let base = handshake_body_len(&address);
    for (name, next_state) in [("login", 2u8), ("transfer", 3)] {
        // Padded to the 512-byte limit with trailing bytes after next_state.
        let hs = raw_handshake(
            0,
            address.as_bytes(),
            address.len() as i32,
            &[next_state],
            512 - base,
        );
        assert_eq!(hs.len(), 514);
        let sent = concat(&[&hs, &login_start()]);
        let mut player = minecraft(&relay).await;
        player.write_all(&sent).await.unwrap();

        let (mut piped, _) = agent.accept_player().await;
        let mut received = vec![0; sent.len()];
        timeout(WAIT, piped.read_exact(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, sent, "{name}");
    }
}

#[tokio::test]
async fn a_handshake_sent_byte_by_byte_reaches_the_agent_unchanged() {
    let relay = relay().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let sent = concat(&[
        &handshake(&format!("{ADDRESS_A}\0FML3\0"), 2),
        &login_start(),
    ]);
    let mut player = minecraft(&relay).await;
    let handshake_len = handshake(&format!("{ADDRESS_A}\0FML3\0"), 2).len();
    for byte in &sent[..handshake_len] {
        player.write_all(&[*byte]).await.unwrap();
        sleep(Duration::from_millis(2)).await;
    }
    player.write_all(&sent[handshake_len..]).await.unwrap();

    let (mut piped, _) = agent.accept_player().await;
    let mut received = vec![0; sent.len()];
    timeout(WAIT, piped.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, sent);
}
