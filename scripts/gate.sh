#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

image=theatron-relay:gate
tmp="$(mktemp -d)"
container=""
notices_container=""

cleanup() {
  local status=$?
  for c in "$container" "$notices_container"; do
    if [ -n "$c" ]; then
      docker rm -f "$c" >/dev/null 2>&1 || true
    fi
  done
  rm -rf "$tmp"
  if [ "$status" -eq 0 ]; then
    echo "GATE: PASS"
  else
    echo "GATE: FAIL"
  fi
}
trap cleanup EXIT

step() { echo "==> $*"; }

step "fmt"
cargo fmt --check
step "clippy"
cargo clippy --locked --all-targets -- -D warnings
step "test"
cargo test --locked
step "deny"
cargo deny --locked check

step "image"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
docker build \
  --build-arg VCS_REF="$(git rev-parse HEAD 2>/dev/null || echo unknown)" \
  --build-arg VERSION="$version" \
  -t "$image" .

step "notices"
# Distroless has no shell: copy the notices out of a created, never started, container.
notices_container="$(docker create "$image")"
docker cp "$notices_container:/usr/share/doc/theatron-relay" "$tmp/notices"
test -s "$tmp/notices/COPYRIGHT-rust-std.html"
grep -q '^2\. musl libc' "$tmp/notices/THIRD_PARTY_NOTICES"
case "$(docker image inspect --format '{{.Architecture}}' "$image")" in
  amd64) triple=x86_64-unknown-linux-musl ;;
  arm64) triple=aarch64-unknown-linux-musl ;;
  *) echo "no musl triple for the image architecture" >&2; exit 1 ;;
esac
cargo tree --locked -e normal --target "$triple" --prefix none --format '{p}' \
  | sed 's/ (\*)$//; s/ (proc-macro)$//; s/ v\([^ ]*\)$/ \1/' \
  | grep -v '^theatron-relay ' | sort -u >"$tmp/crates.expected"
# A crate heading sits between an 80-character rule and its License: line.
awk '/^License: / && length(rule) == 80 && rule ~ /^=+$/ { print heading }
  { rule = heading; heading = $0 }' \
  "$tmp/notices/THIRD_PARTY_NOTICES" | sort -u >"$tmp/crates.actual"
diff -u "$tmp/crates.expected" "$tmp/crates.actual" \
  || { echo "THIRD_PARTY_NOTICES does not list exactly the crates in Cargo.lock" >&2; exit 1; }

step "smoke"
mkdir -p "$tmp/conf/tls"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=localhost" \
  -keyout "$tmp/conf/tls/privkey.pem" -out "$tmp/conf/tls/fullchain.pem" 2>/dev/null
openssl genrsa -out "$tmp/engine-private.pem" 2048 2>/dev/null
openssl rsa -in "$tmp/engine-private.pem" -pubout -out "$tmp/conf/engine-public.pem" 2>/dev/null
cat > "$tmp/conf/relay.toml" <<TOML
[listen]
ops = "0.0.0.0:9100"

[tls]
cert = "/etc/theatron-relay/tls/fullchain.pem"
key = "/etc/theatron-relay/tls/privkey.pem"

[token]
public_key = "/etc/theatron-relay/engine-public.pem"
issuer = "gate"
TOML
# The container runs as a non-root user; make the throwaway files readable.
chmod -R a+rX "$tmp/conf"
chmod a+r "$tmp/conf/tls/privkey.pem"

port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
container="$(docker run -d -p "127.0.0.1:$port:9100" -v "$tmp/conf:/etc/theatron-relay:ro" "$image")"

healthy=""
for _ in $(seq 1 40); do
  if [ "$(curl -fsS "http://127.0.0.1:$port/healthz" 2>/dev/null || true)" = "ok" ]; then
    healthy=1
    break
  fi
  sleep 0.5
done
if [ -z "$healthy" ]; then
  docker logs "$container" || true
  echo "healthz did not answer ok within 20 s" >&2
  exit 1
fi
metrics="$(curl -fsS "http://127.0.0.1:$port/metrics")"
grep -q '^relay_public_addresses_active' <<<"$metrics" \
  || { echo "metrics missing relay_public_addresses_active" >&2; exit 1; }
