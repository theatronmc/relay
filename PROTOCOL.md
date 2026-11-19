# Theatron Relay protocol v1

This document describes what the relay speaks to launcher agents and to Minecraft players. The
Public Address token is issued by the [Theatron engine](https://github.com/theatronmc/theatron);
its contract and test vectors live there, in `packages/shared-types/src/public-address.ts` and
`packages/shared-types/src/__fixtures__/public-address-v1.json`. This repository keeps a copy of
the vectors in `tests/fixtures/core/<snapshot>/`, and `cargo test` checks the relay against it.

## Versions and compatibility

- **Protocol version.** The agent ↔ relay protocol is versioned by `hello.protocol`, an integer;
  this document is version 1. The relay accepts exactly the version it implements: a `hello` with
  any other `protocol` gets `closed{protocol}` and the connection closes, before the token is
  looked at. The ALPN `theatron-relay/1` is checked first; a connection that does not
  negotiate it is closed without an answer.
- **Token contract.** The Public Address token and its test vectors (`public-address-v1.json`) are
  version 1, owned by the engine. The relay does not read a version from the token; it checks the
  claims listed under Token, and a token it cannot verify is `closed{bad_token}`.
- **Today.** Engine, launcher and relay all speak version 1 of both.
- **A future version 2.** The relay ships first and accepts versions 1 and 2 during the overlap;
  the engine and launcher move to 2 afterwards. Rollback runs in reverse: engine and launcher back
  to 1 first, the relay last. The relay drops version 1 only once no supported engine or launcher
  sends it.
- **Address constraint.** A Public Address in a token must be an ASCII LDH name (letters,
  digits, hyphens, dots). The relay lowercases the token's address but otherwise uses it
  as given, while the hostname a player sends is normalised through strict IDNA and back to
  Unicode before lookup. A punycode `xn--` address in a token therefore never matches the
  normalised player hostname and would not route.

## Agent connection

Agents connect over TLS 1.3 with ALPN `theatron-relay/1`.

Every control message is a 4-byte big-endian length followed by UTF-8 JSON, 16384 bytes at most.
The first message on a connection decides its role: `hello` opens a **control connection**,
`attach` turns it into a **player connection**. Anything else, an oversized frame or invalid JSON
gets `closed{reason:"protocol"}` and the connection is closed.

| Direction | `kind` | Fields | Meaning |
|---|---|---|---|
| agent → relay | `hello` | `protocol: 1`, `token` | first message on a control connection |
| agent → relay | `renew` | `token` | new token for the same server and address |
| agent → relay | `ping` / `pong` | — | liveness |
| agent → relay | `attach` | `connectionId` | only message on a player connection, then raw bytes |
| relay → agent | `ready` | `address`, `expiresAt` | the address is routed to this agent |
| relay → agent | `renewed` | `expiresAt` | renewal accepted, expiry moved |
| relay → agent | `incoming` | `connectionId`, `clientAddress`, `clientPort`, `transport?` | a player is waiting; attach within 10 s |
| relay → agent | `closed` | `reason` | `expired`, `taken_over`, `address_in_use`, `bad_token`, `draining`, `protocol` |
| relay → agent | `ping` / `pong` | — | liveness |

- **Token.** RS256 JWT whose signature verifies with any of the trusted engine public keys (no
  `kid` is needed): `iss` is the configured issuer, `aud` is `theatron-relay`, `type` is
  `public-address`, `exp` is in the future (no leeway) and no later than `9999-12-30T22:00:00Z`,
  and `sub` and `address` are present. Otherwise `closed{bad_token}`. The address comes from the
  token only, lowercased. `expiresAt` is the token's `exp` in RFC 3339 UTC, e.g.
  `2100-01-01T00:00:00Z`.
- **Ownership.** A `hello` for the server (`sub`) that already holds the address replaces the old
  session, which gets `closed{taken_over}`. A different server presenting a held address, or a
  `bedrockPort` another live session holds, gets `closed{address_in_use}`, logged at error level.
- **Renewal.** `renew` must carry a valid token for the same `sub` and `address`; otherwise
  `closed{bad_token}` and the route is removed.
- **Expiry.** When `exp` passes without a renewal: `closed{expired}`, the route is removed and the
  control connection closes. Players already piped stay connected.
- **Liveness.** The relay sends `ping` every 15 s and answers `ping` with `pong`. A control
  connection that sends nothing for 45 s is dropped with its route.
- **Players.** For each player the relay sends `incoming` with a fresh `connectionId` (128 random
  bits, 32 lowercase hex characters, single use, valid 10 s, bound to that control session).
  `clientAddress` is the IP without port (IPv6 without brackets). The agent opens a new TLS
  connection and sends `attach{connectionId}`; the relay writes the player's handshake bytes
  exactly as received, then pipes raw bytes both ways. An unknown, used, expired or orphaned
  `connectionId` gets `closed{protocol}`. When the control connection closes, its outstanding
  connection ids die with it.
- **Transport.** `incoming` has no `transport` for a Java player; a Bedrock flow carries
  `transport: "bedrock"` (see below).
- **Draining.** On `SIGTERM` (or `SIGINT`) every agent gets `closed{draining}`, both listeners
  stop accepting, and the process exits once the remaining connections end or the drain deadline
  passes.

A `hello` over the per-IP limit is dropped without an answer, like a network failure. The TLS
handshake and first frame must arrive within 10 s each. A new connection from a source IP that
already has `agent_pending_per_ip` connections still in the TLS handshake or before their first
frame is closed at once without an answer. When the relay holds `agent_pending` such connections
in total, one of them is closed to make room for the new one: the oldest of the source holding
the most.

On a control connection the relay reads at most two frames a second after a burst of 20; faster
frames wait unread on the connection, so their answers come late. A relay frame the agent does not
read within 10 s ends the connection.

## Bedrock

RakNet carries no hostname, so a Bedrock server cannot share port 25565: its port is its route.

- **Claim.** The token may carry `bedrockPort`, the server's Bedrock Relay Port. A port outside
  `listen.bedrock_ports` is `closed{bad_token}`, on `hello` and on `renew`. A `renew` whose
  `bedrockPort` differs from the session's (added, removed or changed) is `closed{bad_token}` too:
  only a `hello` binds, so the agent reconnects with a fresh one.
- **Port.** On `hello` the relay binds `<listen.minecraft IP>:<bedrockPort>/udp`. The port lives
  exactly as long as the session: expiry, a lost connection, a bad renewal, a drain or a restart
  close it. A takeover by the same server with the same port **moves** the open port and its
  flows to the new session, so a control reconnect does not drop Bedrock players; with another
  port or none, the old one closes. A `hello` naming a port another server's live session holds
  is refused `address_in_use`. A bind that still fails after 1 s of retries (another program
  holds the port) is logged at error and the session serves Java only.
- **Flows.** A flow is one source IP and port. Only a RakNet offline message carrying the magic
  `00ffff00fefefefefdfdfdfd12345678` starts one: an unconnected ping (`0x01`/`0x02`, magic at
  offset 9) or an open connection request 1 (`0x05`, magic at offset 1). Anything else from an
  unknown source is dropped. Each flow gets an `incoming` with `transport: "bedrock"` and the
  same single-use, 10 s `connectionId` as Java; up to 32 datagrams wait for the attach, later ones
  are dropped. No attach in 10 s ends the flow; its next offline message starts a new one.
- **Framing.** After `attach{connectionId}` the connection carries datagrams both ways, each a
  2-byte big-endian length then its bytes, 1500 bytes at most. A longer length from the agent
  closes the attach. Datagrams from the agent leave the server's UDP port for the flow's source.
- **Idle.** A flow with no datagram either way for `bedrock_flow_idle_secs` closes its attach.
- **Limits.** Per source IP (IPv6 per /64): `bedrock_flows_per_minute` new flows and
  `bedrock_pongs_per_minute` unconnected pings; over either the datagram is dropped. A flow holds a
  slot of `players_per_address` from its first open connection request (pings never do); over the
  cap that request is dropped. Bedrock bytes share the address's `mbit_per_address` bucket.

## What players see

| Situation | Server list | Login |
|---|---|---|
| unknown address, agent offline, or no `attach` within 10 s | "This Theatron server is offline" | "This Theatron server isn't online right now." |
| over the per-IP connection limit | "Too many connections from your network. Try again in a minute." | "You're connecting too fast. Wait a minute, then try again." |
| player cap reached | passes through to the server | "This Theatron server is full." |
| pre-1.7 client (`0xFE` ping) | "Theatron needs Minecraft 1.7 or later." | — |
| over the per-IP pending cap, or still connecting when a saturated relay evicts it | the connection closes, with no or part of an answer | the connection closes, with no or part of an answer |
| Bedrock, no session holding the port | unreachable: nothing answers, there is no offline message | "Unable to connect" |
| Bedrock, over a limit or the cap | the ping goes unanswered | the join times out |

A client that sends no handshake within 10 s, or a handshake over 512 bytes, is disconnected.
The pending caps (`minecraft_pending_per_ip`, default 16, and `minecraft_pending`, default 1024)
count connections the relay has accepted but not yet piped to an agent: reading the handshake,
waiting for the attach or being answered. Past the per-IP cap a new connection is closed at once;
past the total, a pending connection is closed to admit the new one (the oldest of the source
holding the most), so a pending connection may be closed when the relay is saturated. A piped connection does not count and is
never closed to make room.
Forge/FML markers are stripped and the hostname is normalised before routing.

Every bound and its default is listed under "Limits and abuse" in [README.md](README.md).

