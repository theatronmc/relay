# Theatron Relay

Theatron Relay is an optional Rust service that gives Launcher-managed Minecraft servers a public multiplayer address when the server host cannot accept inbound connections. Players connect to the relay; the Launcher agent connects outward over TLS and forwards their traffic to the local server. The relay verifies short-lived tokens signed by the selected Theatron engine.

Build the relay from source. Running it with a game server requires a compatible token issuer and Launcher agent. The [Community preview](https://github.com/theatronmc/theatron/tree/99b5ae65097aba4954cd39a77c42dcb2ef2b05f6) includes the protocol types but does not issue Public Address tokens.

## Connections

A compatible engine signs address tokens. The [Launcher](https://github.com/theatronmc/launcher) agent opens the outbound connection and forwards traffic to its local Paper server. The relay checks the token against the engine public keys it trusts; it does not call the engine for each connection. A server that already accepts direct player connections does not need the relay.

## Network interfaces

- **Java players:** public TCP listener (default `0.0.0.0:25565`); the Minecraft handshake hostname selects the destination server.
- **Bedrock players:** a public UDP port per connected server whose token carries a Bedrock Relay Port, open only while that server's agent is connected.
- **Launcher agents:** TLS 1.3 listener (default `0.0.0.0:443`) with token-authenticated address claims and a versioned control protocol.
- **Operators:** private health and metrics listener (default `127.0.0.1:9100`).

The wire protocol, limits and what players see are described in [PROTOCOL.md](PROTOCOL.md). Deploying, restarting, rotating certificates and keys, monitoring, upgrading and rolling back are in the [operator guide](docs/operating.md).

Also: [Security](SECURITY.md), [Dependencies](docs/dependencies.md) (what the relay depends on and why advisories are accepted) and [Releasing](docs/releasing.md) (how the image is built and checked).

## Configuration

One TOML file, passed as the only argument (default `./relay.toml`). Paths are read at start;
on `SIGHUP` the certificate, its key and the engine public keys are read again from the same
paths (the TOML file itself is not). Unknown keys are an error.

```toml
# Seconds to let open connections finish after SIGTERM.
drain_deadline_secs = 30                    # default 30

[listen]
minecraft = "0.0.0.0:25565"                 # default
agent = "0.0.0.0:443"                       # default
ops = "127.0.0.1:9100"                      # default; keep it private
bedrock_ports = "20000-29999"               # default; inclusive, must match the issuer's port range

[tls]                                       # required: PEM, reloaded on SIGHUP
cert = "/etc/theatron-relay/tls/fullchain.pem"
key = "/etc/theatron-relay/tls/privkey.pem"

[token]                                     # required; keys reloaded on SIGHUP
public_keys = [                             # engine RS256 public keys, one PEM per file; any may sign
  "/etc/theatron-relay/engine-a.pem",
  "/etc/theatron-relay/engine-b.pem",
]
# public_key = "/etc/theatron-relay/engine.pem"   # one key; set this or public_keys, not both
issuer = "<token issuer>"                    # must equal the issuer the engine signs with

[limits]                                    # beta defaults
connections_per_minute = 30                 # new Minecraft connections per source IP
hellos_per_minute = 10                      # hellos per source IP
players_per_address = 20                    # concurrent logins per Public Address
mbit_per_address = 20                       # shaped, shared by all of an address's connections
bedrock_flows_per_minute = 30               # new Bedrock flows per source IP
bedrock_pongs_per_minute = 60               # unconnected pings per source IP (a pong is 4-40x its ping)
bedrock_flow_idle_secs = 30                 # a silent Bedrock flow closes its attach
minecraft_pending_per_ip = 16               # Minecraft connections per source IP not yet piped to an agent
minecraft_pending = 1024                    # the same, from all sources
agent_pending_per_ip = 128                  # agent connections per source IP in TLS or before their first frame
agent_pending = 1024                        # the same, from all sources
```

The certificate and the engine keys reload independently, each all or nothing: if the certificate
or its key, or any one engine key file, cannot be read or parsed, the relay keeps the previous
certificate or the previous set of engine keys and logs the error. Each key file must hold exactly
one `PUBLIC KEY` (or `RSA PUBLIC KEY`) PEM block; a private key, a certificate or a second block is
an error. Agents already connected keep their session; their next `renew` is checked against the
reloaded keys, and new hellos are checked against them at once.

The Bedrock ports are bound on the IP of `listen.minecraft`; the firewall must open the whole
range for UDP.

Logging uses `RUST_LOG` (default `info`). Each player connection logs one line with its source IP,
address, intent and outcome, and so does each Bedrock flow (`bedrock <ip:port> address=…
intent=ping|connect routed|offline|attach_timeout`); nothing else about players is logged at
`info`. Connections over the per-IP rate limit, pre-1.7 pings, connections closed at a pending
cap, hellos over the per-IP limit and dropped Bedrock datagrams are counted in the metrics and
logged at `debug` only, so a flood cannot fill the log.

The bandwidth limit is a token bucket per address counting both directions, with a burst of
100 ms of traffic; a connection over it is delayed, never dropped.

## Limits and abuse

Every resource a peer can make the relay hold has a bound. Per source IP means per IPv4 address
or per IPv6 /64. Keys in `[limits]` are configurable; the rest are fixed.

| What | Bound | Default |
|---|---|---|
| New Minecraft connections per source IP | `connections_per_minute` | 30 |
| Minecraft connections not yet piped (handshake, waiting for the attach, being answered) | `minecraft_pending_per_ip`, `minecraft_pending` | 16 per source IP, refused past it; 1024 in total, one evicted past it |
| Minecraft handshake | fixed | 512 bytes, within 10 s |
| A refused client reading the relay's answer | fixed | 10 s |
| A player waiting for the agent's attach | fixed | 10 s |
| Logins per Public Address | `players_per_address` | 20 |
| Bandwidth per Public Address, both directions, Java and Bedrock | `mbit_per_address` | 20 Mbit/s |
| Hellos per source IP | `hellos_per_minute` | 10 |
| Agent connections in TLS or before their first frame | `agent_pending_per_ip`, `agent_pending` | 128 per source IP, refused past it; 1024 in total, one evicted past it |
| TLS handshake, then the first frame | fixed | 10 s each |
| Control frame | fixed | 16384 bytes |
| Control frames read from one agent session | fixed | 2 a second after a burst of 20; the rest wait unread |
| A silent control connection | fixed | 45 s |
| A frame or TLS close the agent does not read | fixed | 10 s, then the connection ends |
| Agent sessions per Public Address | fixed | 1; the same server's next hello takes over |
| Connection ids | fixed | single use, 10 s, die with their session |
| New Bedrock flows per source IP | `bedrock_flows_per_minute` | 30 |
| Bedrock unconnected pings per source IP | `bedrock_pongs_per_minute` | 60 |
| Concurrent Bedrock flows per port | fixed | 64 |
| Datagrams queued per Bedrock flow | fixed | 32, later ones are dropped |
| Bedrock datagram | fixed | 1500 bytes |
| A silent Bedrock flow | `bedrock_flow_idle_secs` | 30 s |
| Rate limiter memory | fixed | a source is forgotten once its budget has refilled (pruned every 1024 checks) |

A newcomer over its source's per-IP pending cap is closed at once without an answer. When a
listener's total is full, the newcomer is admitted and a connection still pending on that listener
is closed instead, wherever it was, possibly partway through the relay's own answer. It is the
oldest pending connection of the source (IPv4 address or IPv6 /64) holding the most, the oldest
overall on a tie, so a flood gives way before a source with a single connection, and sources that
fill the total cannot lock everyone out. A connection already piped, or a ready agent session, is
never closed to make room. An agent attach evicted this way leaves its player waiting until the
10 s attach timeout, then refused as offline.

The pending caps are what bound the relay's memory and sockets under a flood: every unanswered connection id, and every `incoming` queued for an agent, belongs to a
pending connection or a Bedrock flow.

What the relay does not bound itself:

- **A piped Java connection** has no idle timeout of its own; the Minecraft server's keepalive
  ends a silent one.
- **TLS handshakes** are capped in number at a time per source IP, not in rate; a peer that
  completes handshakes quickly costs the relay CPU. Rate-limit new connections to the agent port
  in the firewall if that matters.
- **Agent sessions per server** are one per Public Address; how many addresses one agent holds
  depends on the tokens the engine issues.
- **The ops listener** has no limits; keep it private.

## Rotating the engine signing key

`SIGHUP` re-reads the files listed in `public_keys` but not the list itself, so list two paths
before you need them; both may hold the current key. Changing the list, or moving from
`public_key` to `public_keys`, takes a restart.

Replace a key file by writing a temporary file in the same directory and `mv`-ing it over the
path, never by editing it in place: a reload that reads a half-written file keeps the previous
keys, but a restart with one refuses to start and the relay stays down.

Before each `SIGHUP`, note `relay_signing_key_reloads_total{outcome="ok"}` and
`{outcome="failed"}`. A reload worked if `ok` grew by one and `failed` did not grow; the log
also says `Reloaded the engine signing keys` or `Keeping the previous engine signing keys`.

1. Move the new public key over the path that does not hold the key the engine signs with now,
   e.g. `engine-b.pem`, and send `SIGHUP`. Both keys are now trusted.
2. Switch the engine to the new signing key. The engine signs every token it issues (user
   sessions, server credentials and Public Address tokens) with this key, so this is an
   engine-wide operation outside this guide; the relay's part is only the overlap described here.
3. Wait until every Public Address token signed with the old key has expired: they live 600
   seconds, so wait 10 minutes after the last engine replica switched, plus any clock skew
   between the engine and the relay (the relay applies no leeway to `exp`).
4. Move the new public key over the old one (`engine-a.pem`) and send `SIGHUP` again. A token
   signed with the old key is now `bad_token`, on `hello` and on `renew`.

Both paths now hold the new key; the next rotation writes into either of them.

## Building and testing

Requires Rust 1.97 or later.

```sh
cargo build --release --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo deny --locked check
```

`scripts/gate.sh` runs all of the above, builds the container image, smoke-tests it and checks the notices in it; its last line is `GATE: PASS` or `GATE: FAIL`. It needs Docker, `openssl`, `curl` and `python3`.

To build the container image on its own:

```sh
docker build -t theatron-relay .
```

The image holds the static binary (musl, distroless, non-root) and the third-party licence notices for what is linked into it, in `/usr/share/doc/theatron-relay/` (`THIRD_PARTY_NOTICES`, `COPYRIGHT-rust-std.html`). It starts `/etc/theatron-relay/relay.toml`; mount the configuration directory there. The certificate, key and engine public key are whatever paths the configuration names, e.g. `/etc/theatron-relay/tls/fullchain.pem`, `/etc/theatron-relay/tls/privkey.pem` and `/etc/theatron-relay/engine-public.pem`. The image exposes 25565, 443 and 9100; set `listen.ops` to `0.0.0.0:9100` inside the container and publish that port only on a private interface.

```sh
docker run -v /srv/relay:/etc/theatron-relay:ro -p 25565:25565 -p 443:443 -p 127.0.0.1:9100:9100 theatron-relay
```

The tests are black-box: they start the relay on `127.0.0.1:0` or spawn the binary, and speak TCP, TLS and UDP to it as a Minecraft Java or Bedrock client and a launcher agent would. The fixture's test key pair stands in for the engine key, and a second test-only pair in `tests/fixtures/rotation` for its next key, with a self-signed certificate for `localhost`. Each test relay gets a one-port Bedrock range below the OS ephemeral range, so parallel tests never share it.

Run `scripts/check-launcher-contract.sh /path/to/launcher` to compare the [protocol snapshot](tests/fixtures/core/README.md) with a Launcher checkout. Building and testing use the local copy.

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
| `relay_signing_keys_trusted` | gauge | — (files in `token.public_keys`) |
| `relay_signing_key_reloads_total` | counter | `outcome`: `ok`, `failed` (signing key reloads on `SIGHUP`) |
| `relay_connections_pending` | gauge | `listener`: `minecraft`, `agent` (accepted, not yet piped or past the first frame) |
| `relay_connections_dropped_total` | counter | `listener`: `minecraft`, `agent`; `reason`: `per_ip` (refused at accept), `evicted` (a pending connection closed for a newcomer at the total cap) |

Bedrock players holding a slot count in `relay_players_active`.

`GET /healthz` answers `ok`.

## Licence

Theatron Relay is derived from [e4mc-quiclime](https://github.com/vgskye/e4mc-quiclime).
See [NOTICE](NOTICE) for the fork point and modifications. The code is available under
[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
