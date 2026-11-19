use theatron_relay::contract::{
    AgentMessage, CloseReason, MAX_FRAME_BYTES, RelayMessage, read_frame, write_frame,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use crate::support::{
    ADDRESS_A, Agent, WAIT, dial, dial_with_alpn, invalid_tokens, start, start_with, status,
    token_expiring_at, valid_token,
};

fn closed(reason: CloseReason) -> RelayMessage {
    RelayMessage::Closed { reason }
}

#[tokio::test]
async fn a_valid_hello_is_routed_until_the_token_expiry() {
    let relay = start().await;
    let (_agent, answer) = Agent::hello(&relay, valid_token("server_a")).await;
    assert_eq!(
        answer,
        RelayMessage::Ready {
            address: ADDRESS_A.to_string(),
            expires_at: "2100-01-01T00:00:00Z".to_string(),
        }
    );
}

#[tokio::test]
async fn every_invalid_token_is_refused_with_bad_token() {
    let relay = start().await;
    for (name, token) in invalid_tokens() {
        let (mut agent, answer) = Agent::hello(&relay, token).await;
        assert_eq!(answer, closed(CloseReason::BadToken), "{name}");
        agent.assert_closed().await;
    }
}

#[tokio::test]
async fn another_protocol_version_is_refused() {
    let relay = start().await;
    let mut agent = Agent::connect(&relay).await;
    agent
        .send(&AgentMessage::Hello {
            protocol: 2,
            token: valid_token("server_a").to_string(),
        })
        .await;
    assert_eq!(agent.recv().await, closed(CloseReason::Protocol));
}

#[tokio::test]
async fn a_first_message_other_than_hello_or_attach_is_refused() {
    let relay = start().await;
    let mut agent = Agent::connect(&relay).await;
    agent.send(&AgentMessage::Ping).await;
    assert_eq!(agent.recv().await, closed(CloseReason::Protocol));
}

#[tokio::test]
async fn another_server_claiming_a_held_address_gets_address_in_use() {
    let relay = start().await;
    let mut holder = Agent::ready(&relay, valid_token("server_a")).await;
    let (mut claimant, answer) =
        Agent::hello(&relay, valid_token("server_b_claiming_address_of_a")).await;
    assert_eq!(answer, closed(CloseReason::AddressInUse));
    claimant.assert_closed().await;

    let pinging = tokio::spawn(async move { status(&relay, ADDRESS_A).await });
    assert!(matches!(holder.recv().await, RelayMessage::Incoming { .. }));
    pinging.abort();
}

#[tokio::test]
async fn the_same_server_connecting_again_takes_the_address_over() {
    let relay = start().await;
    let mut first = Agent::ready(&relay, valid_token("server_a")).await;
    let mut second = Agent::ready(&relay, valid_token("server_a")).await;
    assert_eq!(first.recv().await, closed(CloseReason::TakenOver));
    first.assert_closed().await;

    let pinging = tokio::spawn(async move { status(&relay, ADDRESS_A).await });
    assert!(matches!(second.recv().await, RelayMessage::Incoming { .. }));
    pinging.abort();
}

#[tokio::test]
async fn a_renewal_for_the_same_server_is_accepted() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    agent
        .send(&AgentMessage::Renew {
            token: valid_token("server_a").to_string(),
        })
        .await;
    assert_eq!(
        agent.recv().await,
        RelayMessage::Renewed {
            expires_at: "2100-01-01T00:00:00Z".to_string()
        }
    );
}

#[tokio::test]
async fn the_latest_expiry_an_rfc_3339_timestamp_can_carry_is_accepted_and_one_later_is_not() {
    let latest = 253_402_207_200;
    let relay = start().await;
    let (_agent, answer) = Agent::hello(&relay, &token_expiring_at(latest)).await;
    assert_eq!(
        answer,
        RelayMessage::Ready {
            address: ADDRESS_A.to_string(),
            expires_at: "9999-12-30T22:00:00Z".to_string(),
        }
    );
    let (_agent, answer) = Agent::hello(&relay, &token_expiring_at(latest + 1)).await;
    assert_eq!(answer, closed(CloseReason::BadToken));
}

#[tokio::test]
async fn a_renewal_for_another_server_closes_the_session_and_its_route() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    agent
        .send(&AgentMessage::Renew {
            token: valid_token("server_b_claiming_address_of_a").to_string(),
        })
        .await;
    assert_eq!(agent.recv().await, closed(CloseReason::BadToken));
    agent.assert_closed().await;
    assert_eq!(
        status(&relay, ADDRESS_A).await,
        "This Theatron server is offline"
    );
}

#[tokio::test]
async fn an_oversized_control_frame_is_refused() {
    let relay = start().await;
    let mut agent = Agent::connect(&relay).await;
    let len = (MAX_FRAME_BYTES + 1) as u32;
    agent.control.write_all(&len.to_be_bytes()).await.unwrap();
    agent.control.flush().await.unwrap();
    assert_eq!(agent.recv().await, closed(CloseReason::Protocol));
}

#[tokio::test]
async fn an_oversized_frame_on_an_open_session_is_refused() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    let len = (MAX_FRAME_BYTES + 1) as u32;
    agent.control.write_all(&len.to_be_bytes()).await.unwrap();
    agent.control.flush().await.unwrap();
    assert_eq!(agent.recv().await, closed(CloseReason::Protocol));
    agent.assert_closed().await;
}

#[tokio::test]
async fn an_unknown_connection_id_cannot_attach() {
    let relay = start().await;
    let agent = Agent::connect(&relay).await;
    let mut stream = agent.attach("5d0f3c1b9a7e4f2c8b6a0e1d3c5b7a9f").await;
    let answer: RelayMessage = timeout(WAIT, read_frame(&mut stream))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, closed(CloseReason::Protocol));
}

#[tokio::test]
async fn hellos_are_rate_limited_per_source_ip() {
    let relay = start_with(|limits| limits.hellos_per_minute = 1.try_into().unwrap()).await;
    let _agent = Agent::ready(&relay, valid_token("server_a")).await;
    let mut limited = Agent::connect(&relay).await;
    limited
        .send(&AgentMessage::Hello {
            protocol: 1,
            token: valid_token("server_b").to_string(),
        })
        .await;
    limited.assert_closed().await;
}

#[tokio::test]
async fn a_client_without_the_relay_alpn_is_refused() {
    let relay = start().await;
    assert!(
        dial_with_alpn(relay.relay.agent_addr, &relay.roots, Some(b"h2"))
            .await
            .is_err()
    );
    let mut control = dial_with_alpn(relay.relay.agent_addr, &relay.roots, None)
        .await
        .unwrap();
    let hello = AgentMessage::Hello {
        protocol: 1,
        token: valid_token("server_a").to_string(),
    };
    write_frame(&mut control, &hello).await.unwrap();
    let mut answer = Vec::new();
    timeout(WAIT, control.read_to_end(&mut answer))
        .await
        .unwrap()
        .ok();
    assert!(answer.is_empty());
}

#[tokio::test]
async fn draining_tells_agents_and_stops_accepting() {
    let relay = start().await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;
    relay.relay.drain();
    assert_eq!(agent.recv().await, closed(CloseReason::Draining));
    agent.assert_closed().await;
    let (minecraft_addr, agent_addr) = (relay.relay.minecraft_addr, relay.relay.agent_addr);
    timeout(WAIT, relay.relay.finished()).await.unwrap();
    assert!(TcpStream::connect(minecraft_addr).await.is_err());
    assert!(dial(agent_addr, &relay.roots).await.is_err());
}
