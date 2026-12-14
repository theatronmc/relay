# Dependency review

The 2026-12-14 lockfile uses Rust 1.97 and crates.io. The image inventory below dates from the November review of the pinned base. Recheck it when the base digest changes.

## Summary

The lock contains 257 dependencies across all targets. The notice generator counts 190 normal dependencies on x86_64 Linux musl and 187 on aarch64 Linux musl, including procedural macros. There are 17 direct dependencies and three test dependencies.

## Direct dependencies

Versions are those in `Cargo.lock`.

| Crate | Locked | Licence | Why the relay needs it | Features |
|---|---|---|---|---|
| axum | 0.8.9 | MIT | HTTP server for the ops listener (`/healthz`, `/metrics`) | defaults off; `http1`, `tokio` |
| env_logger | 0.11.11 | MIT OR Apache-2.0 | Log output, filtered by `RUST_LOG` | defaults |
| eyre | 0.6.14 | MIT OR Apache-2.0 | Error reports for startup, config and key loading | defaults |
| governor | 0.10.4 | MIT | Rate limits: per-source keyed limiter (`routing.rs`), per-session quota (`session.rs`) | defaults |
| idna | 1.1.0 | MIT OR Apache-2.0 | Normalises the hostname in the Minecraft handshake (`hostname.rs`) | defaults |
| jiff | 0.2.37 | Unlicense OR MIT | Formats token expiry as RFC 3339 | defaults off; `std` |
| jsonwebtoken | 12.0.0 | MIT | Verifies RS256 Public Address tokens (`token.rs`) | defaults (`use_pem`) + `rust_crypto` |
| log | 0.4.34 | MIT OR Apache-2.0 | Logging facade | defaults |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | Short synchronous locks (shaping, admission, routing, Bedrock flows, key and certificate reload) | defaults |
| rand | 0.10.3 | MIT OR Apache-2.0 | Random connection ids (`routing.rs`) | defaults |
| serde | 1.0.230 | MIT OR Apache-2.0 | Deserialises the config file, token claims and the core contract | `derive` |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | Minecraft status/disconnect JSON, contract fixture | defaults |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | Typed errors in the protocol decoders | defaults |
| tokio | 1.54.1 | MIT | Async runtime, sockets, timers, signals | `rt-multi-thread`, `macros`, `net`, `io-util`, `time`, `signal`, `sync`, `fs` |
| tokio-rustls | 0.26.6 | MIT OR Apache-2.0 | TLS 1.3 on the agent listener | defaults off; `logging`, `ring` (no aws-lc) |
| tokio-util | 0.7.19 | MIT | `CancellationToken`, `TaskTracker`, `AbortOnDropHandle` | `rt` |
| toml | 1.1.6 | MIT OR Apache-2.0 | Parses `relay.toml` | defaults |
| rcgen (dev) | 0.14.10 | MIT OR Apache-2.0 | Throwaway TLS certificates in tests | defaults |
| sha2 (dev) | 0.11.0 | MIT OR Apache-2.0 | Checks address derivation and the contract fixture digest in tests | defaults |
| tempfile (dev) | 3.27.0 | MIT OR Apache-2.0 | Temporary config directories in process tests | defaults |

`deny.toml` sets `unmaintained = "all"`, so a RustSec "unmaintained" notice on any crate in the graph fails `cargo deny`.

## Transitive tree

The release moved to `jsonwebtoken` 12 with the RustCrypto backend. It resolves `rsa` 0.10.0 and `curve25519-dalek` 5.1.0. Relay verifies RS256 using public keys only. TLS uses ring. The older exceptions for RSA and crypto-bigint have been removed from `deny.toml`.

The lock also includes Serde 1.0.230, serde_json 1.0.157 and pin-project-lite 0.2.19. Run `cargo deny --locked check` against the current advisory database and inspect duplicates with `cargo tree --locked -d`. Use the generated notices for the exact target inventory.

Crates whose code ships under a second licence in a subdirectory: regex-syntax (`src/unicode_tables/LICENSE-UNICODE`) and ring (`third_party/fiat/LICENSE`, `src/polyfill/once_cell/`). The notices generator picks these up.

One linked crate, governor 0.10.4, is published without a licence file (MIT is declared in its `Cargo.toml` only). `notices/crates/governor-0.10.4/LICENSE` is the upstream `LICENSE` at the commit the crate was published from (`9f3a79dd47dd32acd589c562b8d4fefe99b93372`, per its `.cargo_vcs_info.json`).

## What the image contains

The image is the static binary plus the [distroless](https://github.com/GoogleContainerTools/distroless) `static-debian12:nonroot` base, pinned by digest in the `Dockerfile`. The base was inventoried with `docker create` on the pinned digest and `docker export | tar -t` (distroless has no shell, so `docker run` cannot list it):

| Path | From |
|---|---|
| `/usr/local/bin/theatron-relay` | the relay: Rust crates above, Rust standard library, musl libc 1.2.5, LLVM libunwind |
| `/usr/share/doc/theatron-relay/THIRD_PARTY_NOTICES` | generated at build, see [Notices](#notices-for-the-binary) |
| `/usr/share/doc/theatron-relay/THIRD_PARTY_CRATES` | the crate list the notices were generated from |
| `/usr/share/doc/theatron-relay/COPYRIGHT-rust-std.html` | the build toolchain's notices for the Rust standard library |
| Debian 12 packages | `base-files` 12.4+deb12u15, `ca-certificates` 20250419~deb12u1, `media-types` 10.0.0, `netbase` 6.4, `tzdata` 2026b-0+deb12u1 (from `/var/lib/dpkg/status.d/`) |
| `/etc/passwd`, `/etc/group` | `root`, `nobody`, `nonroot` (65532, the user the image runs as) |

About 1,340 files in total, 1,265 of them time zones. The base has no shell, no package manager and no libc: nothing in it executes besides the relay.

The base's own licence notices are at `/usr/share/doc/<package>/copyright`, with full texts in `/usr/share/common-licenses/`. Their declared licences: `ca-certificates` GPL-2+ (tooling) and MPL-2.0 (the Mozilla CA bundle), `netbase` GPL-2, `base-files` GPL (its own prose `copyright`), `media-types` a permissive ad hoc licence, `tzdata` public domain. These ship unmodified, as data files, from Debian; the corresponding source is in the Debian archive for the versions above.

## Notices for the binary

A static binary carries code from every linked crate, and MIT, BSD, ISC, Zlib, Apache-2.0 and Unicode-3.0 all ask that their notices travel with binary copies. The image does this with `/usr/share/doc/theatron-relay/`.

`scripts/third-party-notices.sh <out-dir> [--target <triple>]` writes:

- `THIRD_PARTY_CRATES`: the crate list, one `name version` per line. `scripts/third-party-notices.sh --list [--target <triple>]` prints the same list without writing anything.
- `THIRD_PARTY_NOTICES`: every crate from `cargo tree -e normal` (dev-dependencies and build scripts excluded, proc-macros kept because their output is compiled in), with its declared licence, repository and every licence, copyright and notice file in the published crate, nested ones included. Identical texts are printed once and referenced afterwards. Then musl's `COPYRIGHT`.
- `COPYRIGHT-rust-std.html`: the toolchain's own notices for the standard library and the crates it bundles (`share/doc/rust/COPYRIGHT-library.html` in the sysroot).

It reads only `Cargo.lock`, the unpacked crate sources in `$CARGO_HOME/registry/src` and the committed `notices/` directory, so it needs no tool beyond cargo and a POSIX shell, and no network once the crates are fetched. It fails when a crate has neither a licence file nor a committed copy under `notices/crates/<name>-<version>/`; a version bump of such a crate fails it too, on purpose, until the copy is checked again.

The `notices` stage of the `Dockerfile` runs it after the dependency build, and the runtime stage copies the result into the image. `scripts/gate.sh` copies the directory back out of the built image and fails unless `THIRD_PARTY_CRATES` in it matches `--list` for the image's architecture exactly.

Two committed texts back what the build cannot read from crate sources:

- `notices/musl-1.2.5/COPYRIGHT`: musl's `COPYRIGHT` at tag `v1.2.5` (git.musl-libc.org). Rust 1.97.1 links musl from its own `self-contained` directory, built from musl 1.2.5 (`src/ci/docker/scripts/musl.sh` in rust-lang/rust at tag 1.97.1). The script takes the one `notices/musl-*` directory, so a Rust upgrade only replaces that directory. Check it again on every Rust upgrade.
- `notices/crates/governor-0.10.4/LICENSE`: see [Transitive tree](#transitive-tree).

The LLVM libunwind and C runtime start files that Rust links into static musl binaries are Apache-2.0 WITH LLVM-exception, whose exception lifts the notice requirement for compiled forms; they need no entry.

To read the notices of a built image, see [Verifying a published image](releasing.md#verifying-a-published-image).

## Re-running the review

| When | What |
|---|---|
| Every change to `Cargo.lock` | `cargo deny --locked check`; update the direct-dependency table and this file's counts; the gate checks the notices |
| Every Rust upgrade | check the bundled musl version and update `notices/musl-<version>/`; the standard-library notices follow the toolchain on their own |
| Every base-image digest bump | re-inventory the base (below) and update [What the image contains](#what-the-image-contains) |
| Any time | CI runs `cargo deny --locked check` on every push and pull request against the current advisory database, so a new advisory fails CI without a lockfile change |

Commands:

```sh
cargo deny --locked check                                   # advisories, bans, licences, sources
cargo deny --locked check bans                              # duplicate versions
cargo tree --locked -e normal --target x86_64-unknown-linux-musl   # what is linked
cargo tree --locked -d --target all -e normal,dev,build     # every duplicate
cargo tree --locked -e normal -i <crate>                    # who pulls a crate
cargo metadata --locked --format-version 1                  # licence of every package
scripts/third-party-notices.sh /tmp/relay-notices --target x86_64-unknown-linux-musl

# The base image, without a shell:
id="$(docker create --entrypoint /none gcr.io/distroless/static-debian12:nonroot@sha256:<digest>)"
docker export "$id" | tar -t
docker rm "$id"
```
