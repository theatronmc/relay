#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
launcher=${1:-"$root/../launcher"}
snapshot=$(sed -n 's/^pub const CORE_SNAPSHOT: \&str = "\(.*\)";$/\1/p' "$root/tests/relay/support.rs")
: "${snapshot:?Missing contract snapshot}"
vector="fixtures/core/$snapshot/public-address-v1.json"
cmp "$root/tests/$vector" "$launcher/test/$vector"
echo "Launcher and Relay agree on $snapshot."
