# Security

## Reporting a vulnerability

Report vulnerabilities privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. The report is visible only to you and the maintainers. Do not open a public issue or pull request for a vulnerability.

Include what you can of:

- the relay version or commit, and how it is deployed (container image or binary, operating system);
- the affected interface: the Minecraft listener, the Bedrock UDP ports, the agent TLS listener or the operator listener;
- the steps or a proof of concept that reproduces the issue, and the configuration it needs (remove real keys, certificates and addresses);
- what an attacker gains, and from where (any network peer, a holder of a valid token, the operator's network).

## What happens next

The maintainers reply in the advisory, confirm or decline the issue, and discuss the fix and its disclosure with you there. When a fix is released, the advisory is published with credit to the reporter, unless you ask not to be named.

## Scope

This repository covers the relay itself. Issues in the engine that signs the tokens or in the Launcher belong to the [Theatron](https://github.com/theatronmc/theatron) and [Launcher](https://github.com/theatronmc/launcher) repositories. A self-hosted relay is operated by whoever deploys it; configuration choices that the [operator guide](docs/operating.md) advises against are not vulnerabilities in the relay.
