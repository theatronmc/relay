#!/bin/sh
# Refreshes the core contract vectors from a sibling Theatron checkout. Nothing here is needed to
# build or test the relay: the copied files are committed.
#
#   scripts/sync-core-contract.sh [--snapshot YYYY-MM-DD]
#
# THEATRON_CORE_DIR overrides the checkout (default ../theatron). --snapshot names a new snapshot:
# the current folder moves to it, CORE_SNAPSHOT in tests/relay/support.rs follows, and the README
# table row is rewritten with the new SHA-256.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
core=${THEATRON_CORE_DIR:-$root/../theatron}
support=$root/tests/relay/support.rs
readme=$root/tests/fixtures/core/README.md
upstream=packages/shared-types/src/__fixtures__/public-address-v1.json
name=public-address-v1.json

next=
case ${1-} in
  --snapshot)
    next=${2-}
    case $next in
      [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]) ;;
      *) echo "--snapshot needs a date such as 2026-11-18." >&2; exit 1 ;;
    esac ;;
  '') ;;
  *) echo "usage: $0 [--snapshot YYYY-MM-DD]" >&2; exit 1 ;;
esac

[ -f "$core/$upstream" ] || { echo "Missing $upstream in core checkout $core. Set THEATRON_CORE_DIR." >&2; exit 1; }

current=$(sed -n 's/^pub const CORE_SNAPSHOT: &str = "\(.*\)";$/\1/p' "$support")
[ -n "$current" ] || { echo "CORE_SNAPSHOT not found in $support." >&2; exit 1; }

if [ -n "$next" ] && [ "$next" != "$current" ]; then
  [ ! -e "$root/tests/fixtures/core/$next" ] || { echo "tests/fixtures/core/$next already exists." >&2; exit 1; }
  [ ! -d "$root/tests/fixtures/core/$current" ] || mv "$root/tests/fixtures/core/$current" "$root/tests/fixtures/core/$next"
  sed "s/^pub const CORE_SNAPSHOT: &str = \".*\";$/pub const CORE_SNAPSHOT: \&str = \"$next\";/" "$support" > "$support.tmp"
  mv "$support.tmp" "$support"
  echo "snapshot $current -> $next"
  current=$next
fi

dir=$root/tests/fixtures/core/$current
mkdir -p "$dir"
cp "$core/$upstream" "$dir/$name"

if command -v sha256sum >/dev/null 2>&1; then
  sum=$(sha256sum "$dir/$name" | cut -d' ' -f1)
else
  sum=$(shasum -a 256 "$dir/$name" | cut -d' ' -f1)
fi

row="| $current | \`$name\` | \`$upstream\` | \`$sum\` |"
awk -v row="$row" -v file="\`$name\`" '
  index($0, "| ") == 1 && index($0, file) { print row; next }
  { print }
' "$readme" > "$readme.tmp"
mv "$readme.tmp" "$readme"
echo "$name  $sum  (snapshot $current)"
