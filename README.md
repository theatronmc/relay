# Theatron Relay

Theatron Relay is an optional Rust service that gives Launcher-managed Minecraft servers a public multiplayer address when the server host cannot accept inbound connections. Players connect to the relay; the Launcher agent connects outward over TLS and forwards their traffic to the local server. The relay verifies short-lived tokens signed by the selected Theatron engine.

> **Availability:** This repository holds the relay's source. There is no licence file yet, no release and no published image. The only way to run it today is to build it from source, as described below.

## Connections

The [Theatron engine](https://github.com/theatronmc/theatron) signs address tokens. The [Launcher](https://github.com/theatronmc/launcher) agent opens the outbound connection and forwards traffic to its local Paper server. The relay checks the token with the engine's public key; it does not call the engine for each connection. A server that already accepts direct player connections does not need the relay.

## Network interfaces

- **Java players:** public TCP listener (default `0.0.0.0:25565`); the Minecraft handshake hostname selects the destination server.
- **Bedrock players:** a public UDP port per connected server whose token carries a Bedrock Relay Port, open only while that server's agent is connected.
- **Launcher agents:** TLS 1.3 listener (default `0.0.0.0:443`) with token-authenticated address claims and a versioned control protocol.
- **Operators:** private health and metrics listener (default `127.0.0.1:9100`).

The wire protocol, limits and what players see are described in [PROTOCOL.md](PROTOCOL.md).

## Configuration

One TOML file, passed as the only argument (default `./relay.toml`). Paths are read at start;
the certificate and key are read again on `SIGHUP`. Unknown keys are an error.

```toml
# Seconds to let open connections finish after SIGTERM.
drain_deadline_secs = 30                    # default 30

[listen]
minecraft = "0.0.0.0:25565"                 # default
agent = "0.0.0.0:443"                       # default
ops = "127.0.0.1:9100"                      # default; keep it private
bedrock_ports = "20000-29999"               # default; inclusive, must match the engine's publicAddress.bedrockPorts

[tls]                                       # required: PEM, reloaded on SIGHUP
cert = "/etc/theatron-relay/tls/fullchain.pem"
key = "/etc/theatron-relay/tls/privkey.pem"

[token]                                     # required
public_key = "/etc/theatron-relay/engine-public.pem"   # the engine's RS256 public key (PEM)
issuer = "<auth.issuer>"                    # must equal the issuer the engine signs with

[limits]                                    # beta defaults
connections_per_minute = 30                 # new Minecraft connections per source IP
hellos_per_minute = 10                      # hellos per source IP
players_per_address = 20                    # concurrent logins per Public Address
mbit_per_address = 20                       # shaped, shared by all of an address's connections
bedrock_flows_per_minute = 30               # new Bedrock flows per source IP
bedrock_pongs_per_minute = 60               # unconnected pings per source IP (a pong is 4-40x its ping)
bedrock_flow_idle_secs = 30                 # a silent Bedrock flow closes its attach
```

The Bedrock ports are bound on the IP of `listen.minecraft`; the firewall must open the whole
range for UDP.

Logging uses `RUST_LOG` (default `info`). Each player connection logs one line with its source IP,
address, intent and outcome, and so does each Bedrock flow (`bedrock <ip:port> address=…
intent=ping|connect routed|offline|attach_timeout`); nothing else about players is logged at
`info`. Dropped Bedrock datagrams are counted in the metrics and logged at `debug` only, so a
spoofed flood cannot fill the log.

The bandwidth limit is a token bucket per address counting both directions, with a burst of
100 ms of traffic; a connection over it is delayed, never dropped.

## Building and testing

Requires Rust 1.97 or later.

```sh
cargo build --release --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo deny --locked check
```

`scripts/gate.sh` runs all of the above, builds the container image and smoke-tests it; its last line is `GATE: PASS` or `GATE: FAIL`. It needs Docker, `openssl`, `curl` and `python3`.

To build the container image on its own:

```sh
docker build -t theatron-relay .
```

The image holds only the static binary (musl, distroless, non-root) and starts `/etc/theatron-relay/relay.toml`; mount the configuration directory there. The certificate, key and engine public key are whatever paths the configuration names, e.g. `/etc/theatron-relay/tls/fullchain.pem`, `/etc/theatron-relay/tls/privkey.pem` and `/etc/theatron-relay/engine-public.pem`. The image exposes 25565, 443 and 9100; set `listen.ops` to `0.0.0.0:9100` inside the container and publish that port only on a private interface.

```sh
docker run -v /srv/relay:/etc/theatron-relay:ro -p 25565:25565 -p 443:443 -p 127.0.0.1:9100:9100 theatron-relay
```

The tests are black-box: they start the relay on `127.0.0.1:0` or spawn the binary, and speak TCP, TLS and UDP to it as a Minecraft Java or Bedrock client and a launcher agent would. The fixture's test key pair stands in for the engine key, with a self-signed certificate for `localhost`. Each test relay gets a one-port Bedrock range below the OS ephemeral range, so parallel tests never share it.

`scripts/sync-core-contract.sh` refreshes the committed core test vectors from a sibling Theatron checkout (see `tests/fixtures/core/README.md`); building and testing never need it.

The Launcher repository has an end-to-end test that drives its real relay link against this binary (`RELAY_BIN=<path>/target/debug/theatron-relay bun test --timeout 60000 ./test/online-sharing.system.ts`).

## Running locally

```sh
cargo run -- relay.toml
```

A minimal local `relay.toml` needs only the `[tls]` and `[token]` tables; use unprivileged ports with `[listen]`, e.g. `minecraft = "127.0.0.1:25566"`, `agent = "127.0.0.1:7443"`. A development certificate can come from `mkcert localhost`; an unpackaged Launcher trusts it through `LAUNCHER_RELAY_CA`. The binary logs its bound addresses at start: `Listening: minecraft=… agent=… ops=…`.

## Metrics

`GET /metrics` on the ops listener, Prometheus text. There are no per-address labels.

| Metric | Type | Labels |
|---|---|---|
| `relay_public_addresses_active` | gauge | — |
| `relay_players_active` | gauge | — (login connections holding a player slot) |
| `relay_bytes_total` | counter | `direction`: `player_to_agent`, `agent_to_player` |
| `relay_refusals_total` | counter | `reason`: `rate_limited`, `offline`, `full`, `attach_timeout` |
| `relay_agent_sessions_total` | counter | `outcome`: `ready`, `bad_token`, `address_in_use`, `rate_limited`, `protocol` |
| `relay_bedrock_flows_active` | gauge | — (flows waiting for or holding an attach) |
| `relay_bedrock_flows_total` | counter | — (flows opened) |
| `relay_bedrock_bytes_total` | counter | `direction`: `player_to_agent`, `agent_to_player` (datagram bytes, framing excluded) |
| `relay_bedrock_refusals_total` | counter | `reason`: `rate_limited`, `player_cap`, `not_raknet`, `flow_cap` (64 concurrent flows per port) |

Bedrock players holding a slot count in `relay_players_active`.

`GET /healthz` answers `ok`.

