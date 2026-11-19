# Core contract snapshots

Copies of the Theatron core's protocol test vectors, one folder per snapshot date. They are
committed so the relay builds and tests without a core checkout.

| Snapshot | File | Core source | SHA-256 |
|---|---|---|---|
| 2026-11-18 | `public-address-v1.json` | `packages/shared-types/src/__fixtures__/public-address-v1.json` | `42cb67d11d278a81fe337c7e8b7525d2f04eb326108db89223db91f8544f6c18` |

The key pair in `keys` is a test key published with the vectors. It signs nothing outside tests;
never configure it in a real engine or relay.
