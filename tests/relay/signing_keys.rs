use std::path::PathBuf;

use theatron_relay::{
    config::Config,
    contract::{AgentMessage, CloseReason, RelayMessage},
};

use crate::support::{
    Agent, ROTATION_PRIVATE_KEY, ROTATION_PUBLIC_KEY, certificate, fixture_str, metric,
    start_trusting, token_signed_with, try_start_trusting, valid_token,
};

const BAD_TOKEN: RelayMessage = RelayMessage::Closed {
    reason: CloseReason::BadToken,
};

fn fixture_public_key() -> &'static str {
    fixture_str("/keys/publicKeyPem")
}

fn rotated_token(name: &str) -> String {
    token_signed_with(ROTATION_PRIVATE_KEY, name)
}

#[tokio::test]
async fn tokens_signed_with_any_trusted_key_are_accepted() {
    let relay = start_trusting(&[fixture_public_key(), ROTATION_PUBLIC_KEY]).await;
    let _a = Agent::ready(&relay, valid_token("server_a")).await;
    let _b = Agent::ready(&relay, &rotated_token("server_b")).await;
    metric(&relay, "relay_signing_keys_trusted 2").await;
}

#[tokio::test]
async fn a_token_signed_with_an_untrusted_key_is_refused() {
    let relay = start_trusting(&[fixture_public_key()]).await;
    let (_agent, answer) = Agent::hello(&relay, &rotated_token("server_a")).await;
    assert_eq!(answer, BAD_TOKEN);
}

#[tokio::test]
async fn a_reload_swaps_the_trusted_keys_for_hellos_and_renewals() {
    let relay = start_trusting(&[fixture_public_key()]).await;
    let mut old = Agent::ready(&relay, valid_token("server_a")).await;

    std::fs::write(relay.dir.path().join("engine-0.pem"), ROTATION_PUBLIC_KEY).unwrap();
    assert_eq!(relay.relay.reload_signing_keys().unwrap(), 1);
    metric(&relay, "relay_signing_key_reloads_total{outcome=\"ok\"} 1").await;

    old.send(&AgentMessage::Renew {
        token: valid_token("server_a").to_string(),
    })
    .await;
    assert_eq!(old.recv().await, BAD_TOKEN);
    old.assert_closed().await;

    let (_refused, answer) = Agent::hello(&relay, valid_token("server_b")).await;
    assert_eq!(answer, BAD_TOKEN);
    let _new = Agent::ready(&relay, &rotated_token("server_a")).await;
}

#[tokio::test]
async fn the_documented_rotation_keeps_a_ready_session_through_it() {
    let relay = start_trusting(&[fixture_public_key(), fixture_public_key()]).await;
    let mut agent = Agent::ready(&relay, valid_token("server_a")).await;

    std::fs::write(relay.dir.path().join("engine-1.pem"), ROTATION_PUBLIC_KEY).unwrap();
    relay.relay.reload_signing_keys().unwrap();
    agent
        .send(&AgentMessage::Renew {
            token: rotated_token("server_a"),
        })
        .await;
    assert!(
        matches!(agent.recv().await, RelayMessage::Renewed { .. }),
        "the new key is trusted next to the old one"
    );

    std::fs::write(relay.dir.path().join("engine-0.pem"), ROTATION_PUBLIC_KEY).unwrap();
    relay.relay.reload_signing_keys().unwrap();
    agent
        .send(&AgentMessage::Renew {
            token: rotated_token("server_a"),
        })
        .await;
    assert!(matches!(agent.recv().await, RelayMessage::Renewed { .. }));
    let (_refused, answer) = Agent::hello(&relay, valid_token("server_b")).await;
    assert_eq!(answer, BAD_TOKEN, "the old key is no longer trusted");
}

#[tokio::test]
async fn a_failed_reload_keeps_every_previous_key() {
    let relay = start_trusting(&[fixture_public_key(), fixture_public_key()]).await;
    std::fs::write(relay.dir.path().join("engine-0.pem"), ROTATION_PUBLIC_KEY).unwrap();
    std::fs::write(relay.dir.path().join("engine-1.pem"), "not a key").unwrap();
    assert!(relay.relay.reload_signing_keys().is_err());

    let _agent = Agent::ready(&relay, valid_token("server_a")).await;
    let (_refused, answer) = Agent::hello(&relay, &rotated_token("server_b")).await;
    assert_eq!(
        answer, BAD_TOKEN,
        "the readable file was not swapped in alone"
    );
    metric(
        &relay,
        "relay_signing_key_reloads_total{outcome=\"failed\"} 1",
    )
    .await;
    metric(&relay, "relay_signing_key_reloads_total{outcome=\"ok\"} 0").await;
    metric(&relay, "relay_signing_keys_trusted 2").await;

    std::fs::remove_file(relay.dir.path().join("engine-1.pem")).unwrap();
    assert!(relay.relay.reload_signing_keys().is_err());
    let _still = Agent::ready(&relay, valid_token("server_b")).await;
}

/// Files that hold something other than exactly one public key, with the error each gives.
fn not_one_public_key() -> [(&'static str, String, &'static str); 5] {
    [
        (
            "a PKCS#1 private key",
            include_str!("../fixtures/rotation/private-pkcs1.pem").to_string(),
            "found RSA PRIVATE KEY",
        ),
        (
            "a private key",
            ROTATION_PRIVATE_KEY.to_string(),
            "found PRIVATE KEY",
        ),
        ("a certificate", certificate().cert_pem, "found CERTIFICATE"),
        (
            "two public keys",
            format!("{}\n{ROTATION_PUBLIC_KEY}", fixture_public_key()),
            "more than one PEM block",
        ),
        ("an empty file", String::new(), "no PEM block"),
    ]
}

#[tokio::test]
async fn the_relay_refuses_to_start_unless_each_file_is_one_public_key() {
    for (name, pem, error) in not_one_public_key() {
        let Err(e) = try_start_trusting(&[fixture_public_key(), &pem]).await else {
            panic!("{name} started");
        };
        let message = format!("{e:#}");
        assert!(message.contains(error), "{name}: {message}");
    }
}

#[tokio::test]
async fn a_reload_unless_each_file_is_one_public_key_keeps_the_previous_keys() {
    let relay = start_trusting(&[fixture_public_key()]).await;
    let path = relay.dir.path().join("engine-0.pem");
    for (failures, (name, pem, error)) in (1..).zip(not_one_public_key()) {
        std::fs::write(&path, pem).unwrap();
        let message = format!("{:#}", relay.relay.reload_signing_keys().unwrap_err());
        assert!(message.contains(error), "{name}: {message}");
        metric(
            &relay,
            &format!("relay_signing_key_reloads_total{{outcome=\"failed\"}} {failures}"),
        )
        .await;
    }
    let _agent = Agent::ready(&relay, valid_token("server_a")).await;
}

const TLS: &str = "[tls]\ncert = \"cert.pem\"\nkey = \"key.pem\"\n";

fn parse_token_table(keys: &str) -> Result<Config, toml::de::Error> {
    toml::from_str(&format!(
        "{TLS}\n[token]\n{keys}\nissuer = \"https://engine.example.test\"\n"
    ))
}

#[test]
fn a_single_public_key_is_one_trusted_key() {
    let config = parse_token_table("public_key = \"engine.pem\"").unwrap();
    assert_eq!(config.token.public_keys, ["engine.pem"].map(PathBuf::from));
}

#[test]
fn public_keys_lists_every_trusted_key() {
    let config = parse_token_table("public_keys = [\"a.pem\", \"b.pem\"]").unwrap();
    assert_eq!(
        config.token.public_keys,
        ["a.pem", "b.pem"].map(PathBuf::from)
    );
}

#[test]
fn the_token_keys_must_be_given_exactly_one_way_and_not_empty() {
    for (keys, error) in [
        (
            "public_key = \"a.pem\"\npublic_keys = [\"b.pem\"]",
            "not both",
        ),
        ("", "token needs public_keys"),
        ("public_keys = []", "at least one key"),
        (
            "public_keys = [\"a.pem\"]\nkid = \"x\"",
            "unknown field `kid`",
        ),
    ] {
        let message = parse_token_table(keys).unwrap_err().to_string();
        assert!(message.contains(error), "{keys:?}: {message}");
    }
}
