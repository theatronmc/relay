# Operating the relay

> **There is no released version yet.** This repository holds the source and no published image, so every procedure below starts from a build you make yourself (`docker build` or `cargo build --release --locked`). Where the guide says "pin a version", it means a commit or an image ID of your own build.

This guide is the procedure: what to set up, how to deploy, restart, rotate and upgrade. The [README](../README.md) is the reference for the configuration file, the metrics and the signing-key rotation, and [PROTOCOL.md](../PROTOCOL.md) for what the relay speaks and what players see. This guide links to them instead of repeating them.

You run the relay for your own [Theatron engine](https://github.com/theatronmc/theatron). It trusts the public key of that engine and nothing else, and it needs a domain you control.

## What you need

- A **domain** you can edit DNS for. Two names come out of it: a wildcard base domain for players (`*.play.example.com`) and one name for the Launcher agents (`relay.example.com`). They may be under the same domain.
- A **host with a public IPv4 address** (and IPv6 if you publish `AAAA` records) that is reachable from the internet on the ports below. The relay exists for server hosts that cannot take inbound connections, so it must be the one that can.
- A **publicly trusted TLS certificate** for the agent name. The packaged Launcher trusts only public certificate authorities; a self-signed or private-CA certificate works only with an unpackaged Launcher (`LAUNCHER_RELAY_CA`).
- The **engine's token public key** (a PEM file), from the engine you run. See [Engine configuration that must match](#engine-configuration-that-must-match).
- Rust 1.97 or later, or Docker, to build.

| Port | Protocol | Open to | Config key |
|---|---|---|---|
| 25565 | TCP | the internet (Java players) | `listen.minecraft` |
| 443 | TCP | the internet (Launcher agents, TLS 1.3) | `listen.agent` |
| 20000-20199 | UDP | the internet (Bedrock players) | `listen.bedrock_ports` |
| 9100 | TCP | **private only** (health, metrics) | `listen.ops` |

The relay does not need outbound access: it never calls the engine, and it checks tokens against the key files on disk.

## DNS

1. **Java players.** A wildcard record for the base domain, pointing at the relay host: `*.play.example.com A <IPv4>` (and `AAAA <IPv6>`). Each server gets one address under it, `<10 characters>.play.example.com`, derived from its server id; the relay reads the hostname from the Minecraft handshake and routes by it. Nothing is created per server.
2. **Agents.** A record for the agent endpoint, e.g. `relay.example.com A <IPv4>`. It must be the name on the certificate and the host in the engine's `relayEndpoint`. Use a DNS name, not an IP address: public CAs do not normally issue certificates for IP addresses.
3. **Bedrock players.** Bedrock has no hostname in its handshake, so players type the host and the server's port (the engine tells them `<address>:<bedrockPort>`). Any name that resolves to the relay host works, including the wildcard.

The wildcard needs no wildcard certificate: players speak plain Minecraft to the relay, and TLS exists only between the relay and the agents.

The default listeners are IPv4 (`0.0.0.0`). If you publish `AAAA` records, set the listeners to `[::]` (for example `minecraft = "[::]:25565"`, `agent = "[::]:443"`) and confirm with `ss -ltn` that the ports accept both families on your OS. The Bedrock ports are bound on the IP of `listen.minecraft`.

Check from outside the host:

```sh
dig +short abc.play.example.com relay.example.com
```

## Engine configuration that must match

Set these on the engine, in `config.yml` (or in the file `CONFIG_FILE` points at, which replaces `config.yml` entirely):

| Engine | Relay | Notes |
|---|---|---|
| `publicAddress.baseDomain` | the wildcard's base, `play.example.com` | Without it the engine refuses to issue Public Address tokens. |
| `publicAddress.relayEndpoint` | the agent name and port, `relay.example.com:443` | `host:port`, a DNS name, an IPv4 or a bracketed IPv6 address. The engine publishes it in `/.well-known/theatron-instance` (`capabilities.onlineSharing.relayEndpoint`) only while `baseDomain` is set too; Launchers read it from there. |
| `publicAddress.bedrockPorts` `from` / `to` | `listen.bedrock_ports = "from-to"` | Both ends inclusive. The engine allocates inside its range; the relay refuses a token whose port is outside its own (`bad_token`). This guide's examples use 20000-20199 on both sides (the default on both is 20000-29999); see [Firewall](#firewall) before you choose. |
| `auth.issuer` (default `theatron-engine`) | `token.issuer` | Compared exactly. |
| the public half of the engine's token key | `token.public_keys` (or `public_key`) | One PEM file per key. |

The engine signs Public Address tokens with its own RS256 key pair, the one configured as `JWT_PRIVATE_KEY_FILE` / `JWT_PUBLIC_KEY_FILE` (`secrets/jwt.key.pub` in the engine's `deploy/` layout). The relay needs the **public** file only: copy `jwt.key.pub` to the relay host. Never copy the private key. How the engine creates and stores that pair is described by the [core repository](https://github.com/theatronmc/theatron) (`apps/engine/.env.example`, `deploy/README.md`); this guide does not duplicate it.

Check that the discovery document advertises the relay:

```sh
curl -s https://<your-engine>/.well-known/theatron-instance
```

Rotating the engine's key is a two-sided procedure; the relay side is [Rotating the engine signing key](../README.md#rotating-the-engine-signing-key) in the README.

## Files on the relay host

```
/srv/relay/                     # or /etc/theatron-relay for systemd
  relay.toml
  engine-a.pem                  # engine public key
  engine-b.pem                  # the same key, so the next rotation needs no restart
  tls/
    fullchain.pem               # certificate, then the intermediates
    privkey.pem
```

```toml
# relay.toml
[listen]
ops = "127.0.0.1:9100"          # with Docker: "0.0.0.0:9100", see below
bedrock_ports = "20000-20199"   # the engine's publicAddress.bedrockPorts, from 20000 to 20199

[tls]
cert = "/etc/theatron-relay/tls/fullchain.pem"
key = "/etc/theatron-relay/tls/privkey.pem"

[token]
public_keys = ["/etc/theatron-relay/engine-a.pem", "/etc/theatron-relay/engine-b.pem"]
issuer = "theatron-engine"      # the engine's auth.issuer
```

Everything else has the defaults in the README. The paths in the file are the paths the relay sees: inside the container they are under `/etc/theatron-relay`. Listing two key paths from the start (both holding the current key) is what lets you rotate the engine key later with a `SIGHUP` and no restart.

The files must be readable by the user the relay runs as, and the private key by nobody else. An unreadable or malformed file stops the relay at start with the path in the error.

## TLS certificate for the agent listener

The certificate must be valid for the agent name (`relay.example.com`) and chain to a public CA, with the intermediates in `fullchain.pem`. The relay speaks TLS 1.3 only, with ALPN `theatron-relay/1`.

Get it from any ACME client. For example, with certbot and a DNS or HTTP challenge for `relay.example.com`, then install the files where the relay reads them from a deploy hook, so that renewals reach it without a restart:

```sh
#!/bin/sh
# /etc/letsencrypt/renewal-hooks/deploy/theatron-relay
set -eu
src=/etc/letsencrypt/live/relay.example.com
dst=/srv/relay/tls          # systemd layout: /etc/theatron-relay/tls
gid=65532                   # Docker image; systemd layout: theatron-relay
for f in fullchain privkey; do
  install -m 0640 -g "$gid" "$src/$f.pem" "$dst/.$f.pem.new"
  mv "$dst/.$f.pem.new" "$dst/$f.pem"
done
docker kill --signal=HUP theatron-relay              # systemd: systemctl reload theatron-relay
```

Notes:

- **Replace by `mv`, never by editing in place**, so a reload never reads a half-written file. Mount the *directory* into the container, not single files: a bind-mounted single file keeps pointing at the old inode after a `mv`.
- The certificate and the key are two files, so there is a moment where they do not match. That is safe: a reload that cannot build a valid certificate from the pair keeps the previous one and logs `Keeping the previous agent certificate`. Send `SIGHUP` after both are in place.
- **Permissions.** The container runs as an unprivileged user (uid 65532 in the distroless image), so the files must be readable by it. The hook above gives the files mode `0640` and the relay's group (gid 65532 for the Docker image, the `theatron-relay` group for systemd). Make the configuration directory and `tls/` mode `0750` with the same group (`root:65532`, or `root:theatron-relay`), and keep the engine key files and `relay.toml` `0640` in that group too. Nothing should be world-readable.
- `SIGHUP` swaps the certificate for **new** connections. Agents that are connected keep their session; they pick the new certificate when they reconnect.
- Reload does not read `relay.toml`, so a path change takes a restart.
- Check the result from outside: `openssl s_client -connect relay.example.com:443 -servername relay.example.com -alpn theatron-relay/1 </dev/null 2>/dev/null | openssl x509 -noout -subject -enddate`.
- The relay exposes no certificate expiry metric. Monitor the expiry from outside with the command above (alert at 14 days).

## Firewall

Open 25565/tcp, 443/tcp and the Bedrock UDP range to the internet. Keep 9100 closed to the internet: the ops listener has no authentication.

```sh
# ufw
ufw allow 25565/tcp
ufw allow 443/tcp
ufw allow 20000:20199/udp
```

**Docker bypasses host firewalls like ufw** for published ports: the rules ufw manages are not consulted for them. Publish the ops port on `127.0.0.1` only, and put any block you need for the other ports in the `DOCKER-USER` chain (see [Abuse response](#abuse-response)). Also confirm from a machine outside the host that 9100 is not reachable.

**Choose the Bedrock range once, before the first server enables Bedrock.** The default 20000-29999 is 10000 ports, which is heavy to publish with Docker. This guide uses 20000-20199 on the engine (`publicAddress.bedrockPorts`), the relay (`listen.bedrock_ports`), the firewall and `docker run`. The engine allocates one port per Bedrock-enabled server, so the range bounds how many such servers one relay serves, and it keeps that port. Do not narrow the range afterwards: a server whose port is outside the relay's range gets `bad_token` on every `hello` and `renew`, for Java players too, and the Launcher treats that as final. Widening is safe.

## Deploy with Docker

Build the image from the repository root (there is no published image):

```sh
docker build -t theatron-relay:local .
# note the image ID of what you run; rollback needs the previous tag kept locally (there is no registry):
docker image inspect --format '{{.Id}}' theatron-relay:local   # a local image ID, not a registry digest
```

Run it:

```sh
docker run -d --name theatron-relay \
  --restart unless-stopped \
  --stop-timeout 45 \
  -v /srv/relay:/etc/theatron-relay:ro \
  -p 25565:25565 -p 443:443 \
  -p 127.0.0.1:9100:9100 \
  -p 20000-20199:20000-20199/udp \
  theatron-relay:local
```

- **Config.** The image starts `/etc/theatron-relay/relay.toml`. Mount your directory there read-only. With bridge networking, set `listen.ops = "0.0.0.0:9100"` in the file (inside the container) and publish it on `127.0.0.1` as above.
- **Non-root.** The image is distroless and runs as a non-root user; it has no shell, so use `docker logs` and `docker kill`, not `docker exec`. It binds 443 as non-root because Docker's bridge networking allows unprivileged binds of low ports by default; do not switch to `--network host`, where uid 65532 cannot bind 443 and `ops = "0.0.0.0:9100"` would be exposed on every host interface.
- **Bedrock ports.** Publish exactly the range configured in `bedrock_ports` (a range of 10000 ports creates a lot of forwarding state, which is why the examples use 200). The relay binds a port only while a server holds it.
- **Stop timeout.** `docker stop` waits 10 seconds by default and then kills. Set `--stop-timeout` to `drain_deadline_secs` plus a margin (the README default is 30).
- **Restart policy.** `unless-stopped` restarts the relay after a crash or a host reboot. A configuration error (bad path, unknown key) makes it exit at start and the policy loops; read `docker logs theatron-relay`.
- **Source IPs.** Every limit is per source IP. Run the relay where it sees real player addresses: do not put it behind a TCP proxy or load balancer that hides them (the relay does not read the PROXY protocol). Docker's userland proxy can also hide IPv6 source addresses, so IPv6 players may share one rate-limit budget; and `[::]` listeners fail to bind in a bridge container that has no IPv6.

Reload and restart:

```sh
docker kill --signal=HUP theatron-relay    # certificate and engine keys, no downtime
docker restart theatron-relay              # config file changes: drains first, see below
```

## Deploy with systemd (static binary)

Build and install the binary:

```sh
cargo build --release --locked
install -m 0755 target/release/theatron-relay /usr/local/bin/theatron-relay
useradd --system --no-create-home --shell /usr/sbin/nologin theatron-relay
install -d -m 0750 -o root -g theatron-relay /etc/theatron-relay /etc/theatron-relay/tls   # in the hook: dst=/etc/theatron-relay/tls gid=theatron-relay
```

Put `relay.toml`, the engine keys and the TLS files in `/etc/theatron-relay` (owner `root`, group `theatron-relay`, mode `0640`).

```ini
# /etc/systemd/system/theatron-relay.service
[Unit]
Description=Theatron Relay
After=network-online.target
Wants=network-online.target

[Service]
User=theatron-relay
Group=theatron-relay
ExecStart=/usr/local/bin/theatron-relay /etc/theatron-relay/relay.toml
ExecReload=/bin/kill -HUP $MAINPID
KillSignal=SIGTERM
# At least drain_deadline_secs (default 30) plus a margin.
TimeoutStopSec=45
Restart=on-failure
RestartSec=2
LimitNOFILE=65536

# Port 443 is privileged; 25565 and the Bedrock range are not.
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
PrivateDevices=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_INET AF_INET6
RestrictNamespaces=true
LockPersonality=true
MemoryDenyWriteExecute=true
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
```

```sh
systemctl daemon-reload
systemctl enable --now theatron-relay
journalctl -u theatron-relay -f
```

The relay writes nothing to disk, so `ProtectSystem=strict` needs no writable paths. `Restart=on-failure` does not restart after a clean `systemctl stop`.

## Restart and drain

On `SIGTERM` (or `SIGINT`) the relay logs `Draining`, then:

1. Both public listeners (Minecraft and agent) stop accepting at once. New players and new agents get a refused connection until the new process is up.
2. Every connected agent gets `closed{draining}`, its routes are removed and its Bedrock ports close.
3. Players already piped keep playing until their connection ends, up to `drain_deadline_secs`. At the deadline the process exits and cuts what is left (it logs `Drain deadline reached with connections still open`).
4. The ops listener keeps answering until the process exits.

What people see: Java players already in game stay connected for up to the deadline, then are disconnected; new Java joins see a failed connection, then, once the relay is back and the agent has reconnected, work again. Bedrock players lose their flow as soon as the port closes. A server is joinable again only after its agent has reconnected to the new process and sent a fresh `hello`; budget a few seconds to a minute for that, not zero. Restart in a quiet period, and set `drain_deadline_secs` and the stop timeout so the whole stop fits in them.

`SIGHUP` is the no-downtime path: use it for the certificate and the engine keys. Anything else in `relay.toml` (ports, limits, `drain_deadline_secs`, the list of key paths) needs a restart.

## Rotating the TLS certificate

Renew with your ACME client and let the deploy hook above install the new pair and send `SIGHUP`. Then verify:

1. `journalctl -u theatron-relay` (or `docker logs`) shows `Reloaded the agent certificate`, not `Keeping the previous agent certificate`.
2. `openssl s_client ... | openssl x509 -noout -enddate` from outside shows the new expiry.

If the key changed too, both files must be replaced before the `SIGHUP`. New connections use the new certificate at once; sessions already open are unaffected.

## Rotating the engine signing key

Follow [Rotating the engine signing key](../README.md#rotating-the-engine-signing-key) in the README. In short: the relay trusts several keys at once, you overlap old and new, wait out the 10-minute token lifetime, then retire the old one. All of it is `SIGHUP`, provided the relay was started with two key paths. Confirm each reload through the counters in the next section rather than by eye.

## Health and metrics

The ops listener is plain HTTP and unauthenticated. Reach it from the host (`curl http://127.0.0.1:9100/healthz`), or from a monitoring system over a private network, an SSH tunnel or a VPN. Never publish it on a public address.

```sh
curl -fsS http://127.0.0.1:9100/healthz    # ok
curl -fsS http://127.0.0.1:9100/metrics
```

`/healthz` answers `ok` while the process serves; it does not check the certificate, the engine keys or whether any agent is connected. Use the metrics for those. The full metric list is in the [README](../README.md#metrics). What each means for an operator:

| Metric | Read it as |
|---|---|
| `relay_public_addresses_active` | Servers currently routed. Zero while you expect servers: agents cannot connect (DNS, TLS, token, firewall). |
| `relay_players_active` | Java and Bedrock players holding a slot. Capacity indicator. |
| `relay_bytes_total`, `relay_bedrock_bytes_total` | Traffic; `rate()` of these is your bandwidth. |
| `relay_agent_sessions_total{outcome}` | Agent `hello` results. `ready` is healthy. `bad_token` growing means a key, issuer or clock problem. `address_in_use` means two servers claim one address or Bedrock port. `rate_limited` means a source IP is retrying too fast. `protocol` means a client speaking another version or something else. |
| `relay_refusals_total{reason}` | Java joins refused. `offline` is normal when a friend's server is off; a jump across all addresses means agents are not connected. `rate_limited` and `full` are the per-IP and per-address limits. `attach_timeout` means an agent accepted a player but did not attach in 10 s. |
| `relay_bedrock_refusals_total{reason}` | Dropped Bedrock datagrams. `rate_limited`/`flow_cap` are floods or scans; `not_raknet` is noise on the port; `player_cap` is a full address. |
| `relay_bedrock_flows_active` | Bedrock flows waiting for or holding an attach. |
| `relay_signing_keys_trusted` | Number of key files loaded. It must equal the number you configured. |
| `relay_signing_key_reloads_total{outcome="failed"}` | A `SIGHUP` could not load the keys and the previous ones stay trusted. |
| `relay_connections_pending{listener}` | Connections not yet piped (`minecraft`) or before their first frame (`agent`). Near its total cap (`minecraft_pending`, `agent_pending`) means a flood of slow or silent connections. |
| `relay_connections_dropped_total{listener,reason}` | Pending connections closed by a cap. `per_ip` is one source over its share; `evicted` means the listener's total was full and a pending connection made room, taken from the source holding the most, so real players are cut off while connecting only once the flood's own connections are down to theirs. |

Suggested alerts:

- The scrape or `/healthz` fails for more than a minute (the process is down).
- `increase(relay_signing_key_reloads_total{outcome="failed"}[10m]) > 0`.
- `relay_signing_keys_trusted` differs from the number of configured key files.
- `rate(relay_agent_sessions_total{outcome="bad_token"}[10m])` stays above a baseline for 15 minutes.
- Any `increase(relay_agent_sessions_total{outcome="address_in_use"}[1h]) > 0`.
- `relay_public_addresses_active == 0` for a relay that normally has servers.
- `relay_players_active` above 80% of the number you sized for (see [Capacity](#capacity)).
- A sustained rate of `relay_refusals_total{reason="rate_limited"}` or `relay_bedrock_refusals_total{reason="flow_cap"}`.
- Any sustained `rate(relay_connections_dropped_total{reason="evicted"}[5m]) > 0`: a listener is saturated with pending connections.
- The certificate expiry, from the external check, under 14 days.

Counters reset on restart; use `rate()`/`increase()`, which handle that.

## Logs

Logs go to stderr; `RUST_LOG` sets the level (default `info`, e.g. `RUST_LOG=debug` or `RUST_LOG=theatron_relay=debug`). At `info` the relay logs:

- the start line `Listening: minecraft=… agent=… ops=…`;
- `Agent <ip:port> routes <address> for server <id>` when a session becomes ready, and `Agent session for <address> closed: <reason>` or `lost its connection` when it ends;
- `Bedrock port <ip:port> routes <address>` when a Bedrock port opens;
- one line per Java player connection: `player <ip:port> address=<address> intent=<status|login|transfer> routed|offline|full|attach_timeout`;
- one line per Bedrock flow: `bedrock <ip:port> address=<address> intent=ping|connect routed|offline|attach_timeout`;
- `Reloaded …` after a `SIGHUP`, `Draining` on stop.

At `error`, besides the cases below: `Keeping the previous agent certificate` and `Keeping the previous engine signing keys` after a failed `SIGHUP`.

Errors are logged for an address or Bedrock port claimed by two servers, a Bedrock port that could not be bound (`not bound, serving Java only`), an accept error and a stopped ops endpoint. Java connections over the per-IP rate limit (`player … rate_limited`), pre-1.7 pings (`player … legacy_ping`), connections closed or evicted at a pending cap, hellos over the per-IP limit (`Agent <ip:port> is sending hellos too fast`), dropped Bedrock datagrams and connection resets are `debug` only, so a flood cannot fill the log; the metrics count them.

**Privacy.** The player lines contain the player's source IP address and the server address they joined. That is personal data in many jurisdictions: decide how long you keep logs and who can read them, and say so to your users. Nothing else about players (names, UUIDs, chat) is logged; the relay does not read inside the Minecraft stream beyond the handshake. With journald, `SystemMaxUse=` and `MaxRetentionSec=` bound retention; with Docker, set `--log-opt max-size=… --log-opt max-file=…`.

## Capacity

The relay does no per-player work except copying bytes, so capacity follows connections and bandwidth. What consumes resources:

- **Sockets.** Each Java player is two TCP connections on the relay: the player's, and the agent's TLS attach connection. Each agent adds one control connection. Each Bedrock flow is one attach connection plus datagrams on the server's UDP socket. Raise the file descriptor limit (`LimitNOFILE` above; `--ulimit nofile=` for Docker) comfortably over twice your peak players. Connections that are not yet piped are bounded separately by the pending caps (`minecraft_pending` and `agent_pending`, 1024 each by default), so add those to the descriptor budget.
- **Bandwidth.** The relay carries every player's traffic in both directions: its upstream and downstream both equal the sum of player traffic. `mbit_per_address` (default 20, counted over both directions of one address) caps one server; at the default, peak ≈ `addresses × 20 Mbit` if every server saturated it, which in practice they do not.
- **CPU.** Traffic to the agents is encrypted with TLS 1.3, so CPU grows with throughput. Bedrock adds a small copy per datagram.
- **Memory.** Per connection buffers and small per-address state; it grows with open connections, not with the number of addresses ever seen.
- **Bedrock.** At most 64 concurrent flows per Bedrock port, and one UDP port per Bedrock-enabled server (so the port range bounds those servers).

Measure instead of guessing. Run a realistic load (or watch the first weeks), and record:

```sh
curl -s http://127.0.0.1:9100/metrics | grep -E '^relay_(players_active|public_addresses_active|bedrock_flows_active)'
ls /proc/<pid>/fd | wc -l      # open descriptors; needs root. For a container use its host PID: docker inspect -f '{{.State.Pid}}' theatron-relay
```

Compare `relay_players_active` and the byte rate (`rate(relay_bytes_total[5m])`) with the host's CPU, network interface rate and descriptor count. Size for the busiest of the three at your peak, with headroom, and alert before that point. For one relay host the usual limit is bandwidth.

## Abuse response

Every bound the relay applies, with its default, is listed under [Limits and abuse](../README.md#limits-and-abuse) in the README; the `[limits]` keys are configurable, the rest are fixed. Among the fixed ones, each agent session's control frames are read at most two a second after a burst of 20, so a flood of `renew` or `ping` frames only slows that agent down. In short:

| Limit | Protects against |
|---|---|
| `connections_per_minute`, `minecraft_pending_per_ip`, `minecraft_pending` | Java connection floods, scans and slow or silent clients. |
| `hellos_per_minute`, `agent_pending_per_ip`, `agent_pending` | Agent `hello` floods, token guessing and slow or silent TLS clients. |
| `players_per_address`, `mbit_per_address` | One server taking all the slots or bandwidth (per address). |
| `bedrock_flows_per_minute`, `bedrock_pongs_per_minute`, `bedrock_flow_idle_secs` | Bedrock floods, amplification via unconnected pings and silent flows. |

All limit values take effect only at restart. To tighten: lower the values in `relay.toml` and restart (see [Restart and drain](#restart-and-drain)). Watch `relay_refusals_total{reason="rate_limited"}` afterwards; if real players hit it (many players behind one NAT share an IP's budget), raise it again.

When an abuser is a source IP, block it at the firewall, which is cheaper than any in-process limit. Connections refused by a limit are counted in the metrics but logged only at `debug`, so to find the source run briefly with `RUST_LOG=debug` and read the `player …`, `bedrock …` and `dropped` lines, or use your firewall's connection tracking:

```sh
# Host (not Docker-published ports)
nft add rule inet filter input ip saddr 203.0.113.7 drop

# Docker-published ports: the DOCKER-USER chain is consulted before Docker's own rules
iptables -I DOCKER-USER -s 203.0.113.7 -j DROP
```

For a flood too large for the host, block upstream at your provider. The relay has no allow or deny list and no per-address block of its own. A session ends only when its token expires without a renewal, and players already connected stay until they leave. Restarting the relay disconnects everyone; removing an engine key from `token.public_keys` makes every agent's next hello or renew `bad_token`.

Keep an eye on `rate(relay_bytes_total)` per host with your provider's traffic accounting: the relay itself has no per-address metric labels, by design.

## Upgrade and rollback

Always keep the previous build available.

1. **Read what changed.** Check [PROTOCOL.md](../PROTOCOL.md#versions-and-compatibility): while engine, Launcher and relay all speak version 1, any relay build is interchangeable at the protocol level. On a protocol change, **the relay goes first** (it accepts both versions during the overlap), then the engine and Launchers; **rollback runs in reverse**, engine and Launchers back first, the relay last.
2. **Build and tag.** `docker build -t theatron-relay:<commit> .` for the commit you deploy; record the image ID and the commit, and keep the previous tag locally (there is no registry to pull it from). For systemd, keep the previous binary as `theatron-relay.prev`.
3. **Check the configuration.** Unknown keys are an error, so a new build can refuse an old file and an old build a new one. Start the new build once against a copy on spare ports, or read the README's configuration section for the target commit.
4. **Roll out.** Docker: `docker stop theatron-relay && docker rm theatron-relay`, then `docker run … theatron-relay:<new>` as above. systemd: `install` the new binary, `systemctl restart theatron-relay`. Both drain first and cause the interruption described above, so do it in a quiet period.
5. **Verify.** `Listening:` line in the log, `/healthz` is `ok`, `relay_signing_keys_trusted` is what you configured, and `relay_public_addresses_active` returns to the number from before the restart, as agents reconnect.
6. **Roll back.** Run the previous image or binary the same way. A restart drains, so rolling back costs the same interruption as rolling out. Keep `relay.toml` compatible with both builds until you have confirmed the new one.

The relay keeps no state on disk, so there is nothing to back up beyond `relay.toml`, the engine public keys and your certificate files.

## Troubleshooting

| Symptom | Check |
|---|---|
| The relay exits at start | The error names the cause: an unreadable or malformed file path (`reading …`), an unknown key, a port already bound (`binding …`: another program holds 25565, 443 or 9100; a draining previous instance releases 25565 and 443 when its drain starts but keeps 9100 until it exits), or a key file that is not exactly one public key. |
| Agents get `bad_token` | The `token.issuer` equals the engine's `auth.issuer`; the key file is the public half of the key the engine signs with (`relay_signing_keys_trusted` is nonzero and the reload counters are `ok`); the clocks of the engine and the relay host agree (tokens have no leeway on `exp`; run NTP on both); the token's `bedrockPort` is inside `bedrock_ports`; the engine's `publicAddress.baseDomain` is the one you expect. During a key rotation: the old key was retired before every old-key token expired. |
| Agents cannot connect at all | DNS for the agent name; 443/tcp open; the certificate is valid and public for that name (`openssl s_client`); the engine advertises the endpoint (discovery document). The relay logs `Agent connection … ended` at `debug` for failed TLS handshakes: run with `RUST_LOG=debug` briefly. |
| Players see "This Theatron server is offline" | The server's agent is not connected (`relay_public_addresses_active`, an `Agent … routes <address>` line); the address in the player's hostname equals the token's (the wildcard DNS resolves to this relay, and the player typed the full address); the agent did not attach within 10 s (`attach_timeout`, usually the agent's own network or a certificate it does not trust). |
| "Too many connections from your network" | `rate_limited` refusals: many players behind one IP, or a scan. See [Abuse response](#abuse-response). |
| Players get "Can't connect to server" or a connection that closes at once, with no relay message | A pending cap: their IP already holds `minecraft_pending_per_ip` unpiped connections, or the relay is saturated and evicts pending connections (`relay_connections_dropped_total`). See [Abuse response](#abuse-response). |
| Bedrock players cannot join | UDP range open in every firewall (and published, with Docker); the engine's `bedrockPorts` equals the relay's `bedrock_ports`; the log shows `Bedrock port … routes …` for the server; if it shows `not bound, serving Java only`, another program holds that UDP port. A refused port gives `address_in_use` for the second server. |
| `address_in_use` in the logs | Two different servers present the same address or Bedrock port. Usually a duplicated server (cloned data), or two engines sharing one relay, which allocate Bedrock ports independently; the relay is meant to serve one engine. |
| A `SIGHUP` seemed to do nothing | Look for `Keeping the previous …` in the log and the `failed` reload counter: the old certificate or keys are still in use because the new file did not load. |
