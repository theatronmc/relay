# Dependency review

What the relay depends on, what ends up in its binary and image, and why each open advisory is accepted. Reviewed on 2026-11-26 against the `Cargo.lock` of that date, Rust 1.97.1, cargo-deny 0.20.2 and the RustSec advisory database of the same day. Re-run it when any of those change: see [Re-running the review](#re-running-the-review).

## Summary

| | |
|---|---|
| Direct dependencies | 17 normal, 3 dev-only |
| Packages in `Cargo.lock` | 268, every target and kind (dev, build, Windows, WASM) |
| Crates linked into the binary | 194 on `x86_64-unknown-linux-musl`, 190 on `aarch64-unknown-linux-musl`, plus the Rust standard library and musl libc |
| Sources | crates.io only (`[sources]` in `deny.toml` refuses any other registry or git source) |
| Licences | all within the allow list in `deny.toml`; no copyleft licence is linked |
| Apache-2.0 `NOTICE` files | none in any linked crate |
| Ignored advisories | 2, both in the token-verification stack: [below](#ignored-advisories) |
| Duplicate versions | 9 crates, all warnings: [below](#duplicate-versions) |

## Direct dependencies

Release dates come from the crates.io API on 2026-11-26. "Newest" is the newest stable release on that day, when it differs from the locked one.

| Crate | Locked | Licence | Why the relay needs it | Locked release | Newest | Features |
|---|---|---|---|---|---|---|
| axum | 0.8.9 | MIT | HTTP server for the ops listener (`/healthz`, `/metrics`) | 2026-04-14 | same | defaults off; `http1`, `tokio` |
| env_logger | 0.11.11 | MIT OR Apache-2.0 | Log output, filtered by `RUST_LOG` | 2026-06-25 | 0.11.12 | defaults |
| eyre | 0.6.14 | MIT OR Apache-2.0 | Error reports for startup, config and key loading | 2026-08-11 | same | defaults |
| governor | 0.10.4 | MIT | Rate limits: per-source keyed limiter (`routing.rs`), per-session quota (`session.rs`) | 2025-12-16 | same | defaults |
| idna | 1.1.0 | MIT OR Apache-2.0 | Normalises the hostname in the Minecraft handshake (`hostname.rs`) | 2025-08-21 | same | defaults |
| jiff | 0.2.37 | Unlicense OR MIT | Formats token expiry as RFC 3339 | 2026-09-12 | 1.0.3 | defaults off; `std` |
| jsonwebtoken | 11.1.0 | MIT | Verifies RS256 Public Address tokens (`token.rs`) | 2026-09-16 | 12.0.0 | defaults (`use_pem`) + `rust_crypto` |
| log | 0.4.34 | MIT OR Apache-2.0 | Logging facade | 2026-08-22 | 0.4.35 | defaults |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | Short synchronous locks (shaping, admission, routing, Bedrock flows, key and certificate reload) | 2025-10-03 | 0.13.0 | defaults |
| rand | 0.10.3 | MIT OR Apache-2.0 | Random connection ids (`routing.rs`) | 2026-09-20 | 0.10.4 | defaults |
| serde | 1.0.229 | MIT OR Apache-2.0 | Deserialises the config file, token claims and the core contract | 2026-07-18 | same | `derive` |
| serde_json | 1.0.151 | MIT OR Apache-2.0 | Minecraft status/disconnect JSON, contract fixture | 2026-07-20 | 1.0.154 | defaults |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | Typed errors in the protocol decoders | 2026-09-23 | same | defaults |
| tokio | 1.54.1 | MIT | Async runtime, sockets, timers, signals | 2026-10-21 | same | `rt-multi-thread`, `macros`, `net`, `io-util`, `time`, `signal`, `sync`, `fs` |
| tokio-rustls | 0.26.6 | MIT OR Apache-2.0 | TLS 1.3 on the agent listener | 2026-09-28 | same | defaults off; `logging`, `ring` (no aws-lc) |
| tokio-util | 0.7.19 | MIT | `CancellationToken`, `TaskTracker`, `AbortOnDropHandle` | 2026-07-21 | 0.7.20 | `rt` |
| toml | 1.1.6 | MIT OR Apache-2.0 | Parses `relay.toml` | 2026-09-10 | 1.2.3 | defaults |
| rcgen (dev) | 0.14.10 | MIT OR Apache-2.0 | Throwaway TLS certificates in tests | 2026-08-28 | same | defaults |
| sha2 (dev) | 0.11.0 | MIT OR Apache-2.0 | Checks address derivation and the contract fixture digest in tests | 2026-03-25 | 0.11.2 | defaults |
| tempfile (dev) | 3.27.0 | MIT OR Apache-2.0 | Temporary config directories in process tests | 2026-03-11 | same | defaults |

Every direct dependency had a release within the last 16 months; governor (2025-12-16) and idna (2025-08-21) are the oldest and both are on their newest version. `deny.toml` sets `unmaintained = "all"`, so a RustSec "unmaintained" notice on any crate in the graph fails `cargo deny`.

## Transitive tree

The 194 linked crates on `x86_64-unknown-linux-musl` (`cargo tree -e normal --target x86_64-unknown-linux-musl`, proc-macros included) by declared licence:

| Licence expression | Crates |
|---|---|
| MIT OR Apache-2.0 (in any spelling) | 131 |
| MIT | 27 |
| Unicode-3.0 (ICU4X crates under idna) | 18 |
| Unlicense OR MIT | 4 |
| ISC | 3 (rustls-webpki, simple_asn1, untrusted) |
| BSD-3-Clause | 3 (curve25519-dalek, ed25519-dalek, subtle) |
| Apache-2.0 | 2 (nonzero_ext, sync_wrapper) |
| Apache-2.0 AND ISC | 1 (ring) |
| Apache-2.0 OR ISC OR MIT | 1 (rustls) |
| BSD-2-Clause OR Apache-2.0 OR MIT | 1 (zerocopy) |
| MIT AND BSD-3-Clause | 1 (matchit) |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 (unicode-ident) |
| Zlib | 1 (foldhash) |

Across all 268 packages in `Cargo.lock` (`cargo metadata`) the only additional expressions are `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`, `MIT OR Apache-2.0 OR BSD-1-Clause` and `MIT OR Apache-2.0 OR LGPL-2.1-or-later` (r-efi, UEFI targets only, never linked here).

Crates whose code ships under a second licence in a subdirectory: regex-syntax (`src/unicode_tables/LICENSE-UNICODE`) and ring (`third_party/fiat/LICENSE`, `src/polyfill/once_cell/`). The notices generator picks these up.

One linked crate, governor 0.10.4, is published without a licence file (MIT is declared in its `Cargo.toml` only). `notices/crates/governor-0.10.4/LICENSE` is the upstream `LICENSE` at the commit the crate was published from (`9f3a79dd47dd32acd589c562b8d4fefe99b93372`, per its `.cargo_vcs_info.json`).

### Duplicate versions

`cargo deny --locked check bans` warns about 9 crates:

| Crate | Versions | Pulled by |
|---|---|---|
| rand | 0.8, 0.9, 0.10 | jsonwebtoken and rsa; governor; the relay |
| rand_core | 0.6, 0.9, 0.10 | as rand |
| rand_chacha | 0.3, 0.9 | as rand |
| getrandom | 0.2, 0.3, 0.4 | jsonwebtoken's RustCrypto stack; governor; rand 0.10 and tempfile |
| cpufeatures | 0.2, 0.3 | RustCrypto (sha2 0.10, curve25519); rand 0.10 and sha2 0.11 (dev) |
| hashbrown | 0.14, 0.16 | dashmap under governor; governor |
| syn | 2, 3 | most proc-macros; displaydoc under the ICU4X crates |
| r-efi | 5, 6 | getrandom, UEFI only |
| windows-sys | 0.52, 0.61 | Windows only |

`cargo tree -d` also lists pairs where one side is dev-only (base64, pem, sha2, digest and friends through rcgen and sha2 0.11). Most of the duplication comes from jsonwebtoken 11; jsonwebtoken 12 moves to the versions the rest of the tree uses (see [Backend choice](#jsonwebtoken-backend)).

## Ignored advisories

`deny.toml` ignores two advisories. Both sit in the crates jsonwebtoken's `rust_crypto` backend pulls in. Each was checked against the code as of this review.

### RUSTSEC-2023-0071, rsa 0.9.10 (Marvin attack)

The advisory: RSA private-key operations (decryption, signing) in `rsa` before 0.10 are not constant time, so a network attacker who can time them may recover the private key. Patched in rsa 0.10.

Why it does not apply: the relay never holds an RSA private key in `rsa`.

- `src/token.rs` builds every key with `DecodingKey::from_rsa_pem`, after `public_key()` refuses any PEM block other than `PUBLIC KEY` or `RSA PUBLIC KEY` (so a private key placed in `token.public_keys` is rejected at startup, not used).
- Verification is `jsonwebtoken::decode` with `Validation::new(Algorithm::RS256)`, which is an RSA public-key operation on public data.
- Nothing under `src/` calls `EncodingKey` or `jsonwebtoken::encode`. The only signing with `rsa` is in `tests/relay/support.rs`, to mint test tokens; it is not in the binary.
- The relay's one private key is the TLS key of the agent listener (`src/tls.rs`). It is loaded by rustls and used through the `ring` provider (`builder_with_provider(ring::default_provider())`), not through `rsa`.

### RUSTSEC-2026-0387, crypto-bigint 0.5.5 (non-constant-time arithmetic)

The advisory: several crypto-bigint operations meant to be constant time may branch on secret values. Patched in 0.7.6.

Why it does not apply: crypto-bigint 0.5 reaches the relay only through `elliptic-curve`, under jsonwebtoken's `p256` and `p384` (ES256/ES384).

- The relay accepts RS256 only. jsonwebtoken checks the token header's `alg` against `Validation::algorithms` before it touches a key (`decoding.rs`, `InvalidAlgorithm`), and every key is an RSA key, so no ECDSA code runs on a token.
- Even if it did, ECDSA verification works on public values (the public key, the signature, the message hash). No secret integer exists in the relay's use of it.
- `rsa` 0.9 uses `num-bigint-dig`, not crypto-bigint.

Exit: jsonwebtoken 12.0.0 (2026-11-13) depends on `rsa ^0.10`, which is patched, and `p256`/`p384 ^0.14`, which move off crypto-bigint 0.5. Upgrading should let both ignores go; confirm with `cargo deny` once the lockfile has it. It is a major-version bump with its own review and tests, not part of this review.

## jsonwebtoken backend

jsonwebtoken 10 and later need one crypto backend, chosen by feature: `rust_crypto` (the RustCrypto crates) or `aws_lc_rs` (AWS-LC, a C/assembly library through `aws-lc-sys`). The relay uses `rust_crypto`.

| | `rust_crypto` (current) | `aws_lc_rs` |
|---|---|---|
| Build | Pure Rust; the musl static build needs nothing beyond the Rust image | Compiles AWS-LC from C/assembly: needs CMake and a C toolchain in the build stage; slower builds; cross-compiling for musl needs a matching C cross toolchain |
| Crates added | ed25519-dalek, hmac, p256, p384, rand 0.8, rsa, sha2 and their RustCrypto dependencies (76 crates in jsonwebtoken's subtree, many shared) | aws-lc-rs, aws-lc-sys (fewer crates, one large C library) |
| Advisories today | the two above, both ignored with reasons | none of the two |
| Licences | already in the allow list | `aws-lc-sys` declares `ISC AND (Apache-2.0 OR ISC) AND OpenSSL`; `OpenSSL` would join the allow list |
| Crypto libraries in the binary | ring (for TLS) plus RustCrypto (for tokens) | ring (for TLS) plus AWS-LC (for tokens): two C crypto libraries, unless rustls also switches to aws-lc-rs |

Recommendation: keep `rust_crypto`. The relay only verifies RS256 with public keys, where neither advisory applies, and the pure-Rust build keeps the Dockerfile and the static musl binary simple. The way out of both advisories is the jsonwebtoken 12 upgrade, not a backend change.

## What the image contains

The image is the static binary plus the [distroless](https://github.com/GoogleContainerTools/distroless) `static-debian12:nonroot` base, pinned by digest in the `Dockerfile`. The base was inventoried with `docker create` on the pinned digest and `docker export | tar -t` (distroless has no shell, so `docker run` cannot list it):

| Path | From |
|---|---|
| `/usr/local/bin/theatron-relay` | the relay: Rust crates above, Rust standard library, musl libc 1.2.5, LLVM libunwind |
| `/usr/share/doc/theatron-relay/THIRD_PARTY_NOTICES` | generated at build, see [Notices](#notices-for-the-binary) |
| `/usr/share/doc/theatron-relay/COPYRIGHT-rust-std.html` | the build toolchain's notices for the Rust standard library |
| Debian 12 packages | `base-files` 12.4+deb12u15, `ca-certificates` 20250419~deb12u1, `media-types` 10.0.0, `netbase` 6.4, `tzdata` 2026b-0+deb12u1 (from `/var/lib/dpkg/status.d/`) |
| `/etc/passwd`, `/etc/group` | `root`, `nobody`, `nonroot` (65532, the user the image runs as) |

About 1,340 files in total, 1,265 of them time zones. The base has no shell, no package manager and no libc: nothing in it executes besides the relay.

The base's own licence notices are at `/usr/share/doc/<package>/copyright`, with full texts in `/usr/share/common-licenses/`. Their declared licences: `ca-certificates` GPL-2+ (tooling) and MPL-2.0 (the Mozilla CA bundle), `netbase` GPL-2, `base-files` GPL (its own prose `copyright`), `media-types` a permissive ad hoc licence, `tzdata` public domain. These ship unmodified, as data files, from Debian; the corresponding source is in the Debian archive for the versions above.

## Notices for the binary

A static binary carries code from every linked crate, and MIT, BSD, ISC, Zlib, Apache-2.0 and Unicode-3.0 all ask that their notices travel with binary copies. The image does this with `/usr/share/doc/theatron-relay/`.

`scripts/third-party-notices.sh <out-dir> [--target <triple>]` writes:

- `THIRD_PARTY_NOTICES`: every crate from `cargo tree -e normal` (dev-dependencies and build scripts excluded, proc-macros kept because their output is compiled in), with its declared licence, repository and every licence, copyright and notice file in the published crate, nested ones included. Identical texts are printed once and referenced afterwards. Then musl's `COPYRIGHT`.
- `COPYRIGHT-rust-std.html`: the toolchain's own notices for the standard library and the crates it bundles (`share/doc/rust/COPYRIGHT-library.html` in the sysroot).

It reads only `Cargo.lock`, the unpacked crate sources in `$CARGO_HOME/registry/src` and the committed `notices/` directory, so it needs no tool beyond cargo and a POSIX shell, and no network once the crates are fetched. It fails when a crate has neither a licence file nor a committed copy under `notices/crates/<name>-<version>/`; a version bump of such a crate fails it too, on purpose, until the copy is checked again.

The `notices` stage of the `Dockerfile` runs it after the dependency build, and the runtime stage copies the result into the image. `scripts/gate.sh` copies the directory back out of the built image and fails unless the crates listed match `cargo tree` for the image's architecture exactly.

Two committed texts back what the build cannot read from crate sources:

- `notices/musl-1.2.5/COPYRIGHT`: musl's `COPYRIGHT` at tag `v1.2.5` (git.musl-libc.org). Rust 1.97.1 links musl from its own `self-contained` directory, built from musl 1.2.5 (`src/ci/docker/scripts/musl.sh` in rust-lang/rust at tag 1.97.1). Check it again on every Rust upgrade.
- `notices/crates/governor-0.10.4/LICENSE`: see [Transitive tree](#transitive-tree).

The LLVM libunwind and C runtime start files that Rust links into static musl binaries are Apache-2.0 WITH LLVM-exception, whose exception lifts the notice requirement for compiled forms; they need no entry.

To read the notices of a built image:

```sh
id="$(docker create theatron-relay:<tag>)"
docker cp "$id:/usr/share/doc/theatron-relay" ./relay-notices
docker rm "$id"
```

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
