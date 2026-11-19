use sha2::{Digest, Sha256};
use theatron_relay::{
    config::Listen,
    contract::{
        AgentMessage, FrameError, MAX_DATAGRAM_BYTES, RelayMessage, encode_datagram, read_datagram,
    },
    token::{Grant, TokenVerifier},
};

use crate::support::{
    CORE_SNAPSHOT, FIXTURE, FIXTURE_FILE, fixture_path, fixture_str, invalid_tokens,
};

const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

fn public_address(server_id: &str, base_domain: &str) -> String {
    let digest = Sha256::digest(server_id.to_lowercase().as_bytes());
    let label: String = (0..10)
        .map(|i| {
            let index = (i * 5..i * 5 + 5).fold(0, |index, bit| {
                (index << 1) | ((digest[bit / 8] >> (7 - bit % 8)) & 1) as usize
            });
            ALPHABET[index] as char
        })
        .collect();
    format!("{label}.{}", base_domain.to_lowercase())
}

#[test]
fn fixture_matches_the_digest_in_the_readme() {
    let readme = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/core/README.md"
    ))
    .unwrap();
    let recorded = readme
        .lines()
        .filter(|line| line.starts_with(&format!("| {CORE_SNAPSHOT} |")))
        .find(|line| line.contains(FIXTURE_FILE))
        .and_then(|line| line.split('`').nth(5))
        .expect("README lists the current snapshot's fixture with its SHA-256");
    let actual = Sha256::digest(std::fs::read(fixture_path()).unwrap());
    let actual: String = actual.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(actual, recorded);
}

fn verifier() -> TokenVerifier {
    TokenVerifier::new(
        fixture_str("/keys/publicKeyPem").as_bytes(),
        fixture_str("/issuer"),
    )
    .unwrap()
}

#[test]
fn addresses_derive_like_the_contract() {
    for vector in FIXTURE["addresses"].as_array().unwrap() {
        assert_eq!(
            public_address(
                vector["serverId"].as_str().unwrap(),
                fixture_str("/baseDomain")
            ),
            vector["address"].as_str().unwrap(),
        );
    }
}

#[test]
fn every_valid_token_is_accepted_with_its_claims() {
    let verifier = verifier();
    for valid in FIXTURE["tokens"]["valid"].as_array().unwrap() {
        let claims = &valid["claims"];
        assert_eq!(
            verifier.verify(valid["token"].as_str().unwrap()),
            Some(Grant {
                sub: claims["sub"].as_str().unwrap().to_string(),
                address: claims["address"].as_str().unwrap().to_string(),
                expires_at: claims["exp"].as_u64().unwrap(),
                bedrock_port: claims
                    .get("bedrockPort")
                    .map(|port| u16::try_from(port.as_u64().unwrap()).unwrap()),
            }),
            "{}",
            valid["name"],
        );
    }
}

#[test]
fn every_invalid_token_is_refused() {
    let verifier = verifier();
    for (name, token) in invalid_tokens() {
        assert_eq!(verifier.verify(token), None, "{name}");
    }
}

#[test]
fn every_message_example_round_trips() {
    for example in FIXTURE["messages"]["agent"].as_array().unwrap() {
        let message: AgentMessage = serde_json::from_value(example.clone()).unwrap();
        assert_eq!(&serde_json::to_value(message).unwrap(), example);
    }
    for example in FIXTURE["messages"]["relay"].as_array().unwrap() {
        let message: RelayMessage = serde_json::from_value(example.clone()).unwrap();
        assert_eq!(&serde_json::to_value(message).unwrap(), example);
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[tokio::test]
async fn every_datagram_vector_frames_and_reads_back() {
    assert_eq!(
        FIXTURE["maxDatagramBytes"].as_u64(),
        Some(MAX_DATAGRAM_BYTES as u64)
    );
    for vector in FIXTURE["datagrams"].as_array().unwrap() {
        let datagram = hex(vector["datagram"].as_str().unwrap());
        let frame = hex(vector["frame"].as_str().unwrap());
        assert_eq!(encode_datagram(&datagram).as_ref(), Some(&frame));
        assert_eq!(
            read_datagram(&mut frame.as_slice()).await.unwrap(),
            datagram
        );
    }
}

#[tokio::test]
async fn a_datagram_over_the_limit_is_neither_framed_nor_read() {
    assert!(encode_datagram(&[0; MAX_DATAGRAM_BYTES]).is_some());
    assert_eq!(encode_datagram(&[0; MAX_DATAGRAM_BYTES + 1]), None);
    let mut frame = ((MAX_DATAGRAM_BYTES + 1) as u16).to_be_bytes().to_vec();
    frame.resize(MAX_DATAGRAM_BYTES + 3, 0);
    assert!(matches!(
        read_datagram(&mut frame.as_slice()).await,
        Err(FrameError::Oversized(1501))
    ));
}

#[test]
fn the_default_bedrock_range_is_the_contract_s() {
    let range = Listen::default().bedrock_ports;
    assert_eq!(
        (u64::from(range.from), u64::from(range.to)),
        (
            FIXTURE["bedrockPorts"]["from"].as_u64().unwrap(),
            FIXTURE["bedrockPorts"]["to"].as_u64().unwrap()
        )
    );
}
