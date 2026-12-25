# Security policy

DataStratum handles database credentials, connects to live databases and can apply changes to them, so we take reports about it seriously. Thank you for helping keep its users safe. What DataStratum keeps on your computer and what it sends is in the [privacy policy](PRIVACY.md).

## Supported versions

DataStratum is a technical preview and is not production-ready. Security fixes are made on the `main` branch and apply to the 0.1.x preview line. The 0.1.0 technical preview is published as a pre-release on the Releases page. There are no maintained release branches, and DataStratum does not update itself, so a fix reaches installers only in a later release. If you build DataStratum yourself, rebuild from the latest `main` to pick up fixes.

| Version | Supported |
|---|---|
| 0.1.x (technical preview, `main`) | Yes |
| Anything older | No |

## Reporting a vulnerability

**Please do not report security vulnerabilities in public issues, pull requests or discussions.**

[Report a vulnerability privately](https://github.com/maikelohcfg/datastratum/security/advisories/new) on this repository's **Security** tab. Only you and the maintainers can see the report. GitHub explains the form in [Privately reporting a security vulnerability](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability).

If the link or the button is unavailable, you can use **Issues → New issue → Request a maintainer contact** to ask for a private channel. This general request and your username will be public. Omit the reason, technical details and contact information. If even the request must remain confidential, wait for a verified private channel.

## What to include

A useful report lets us reproduce the problem and judge its impact:

- The DataStratum version or Git commit, and how you built or installed it.
- Your operating system and architecture.
- The database engine and version involved, and how you connected (direct, TLS, SSH bastion, local file).
- The entry point: desktop workbench, `datastratum` CLI, `datastratum-mcp` companion, or a plugin.
- Step-by-step reproduction, the expected behavior, and what happened instead.
- The impact as you understand it, for example credential disclosure, an unapproved database write, bypass of a review or grant, or data loss.
- Any proof-of-concept code, kept as small as possible.

Use synthetic data only. Redact passwords, keys, tokens, connection strings, hostnames and personal data from logs, screenshots and samples before you send them.

## What to expect

- We aim to acknowledge a report within seven days.
- We will confirm whether we can reproduce the problem, discuss its severity with you, and keep you informed while a fix is prepared.
- Security fixes get a targeted regression test before they are merged. They are also reviewed by someone other than their author when a second reviewer is available; the project has one maintainer today.
- We will publish a GitHub security advisory once a fix is available, and credit you there unless you ask us not to.
- Please give us a reasonable chance to fix the problem before disclosing it publicly. We will agree a disclosure date with you, normally no later than 90 days after the report.

This is a volunteer-maintained preview, so response times are best effort.

## Scope

In scope: the code in this repository, including the desktop host and WebView boundary, the CLI, the MCP companion and its pairing and grants, the plugin host, credential storage, profile and workspace files, and the bundled fixtures and scripts.

Out of scope: vulnerabilities in the database servers themselves, in third-party dependencies that are already publicly known (report those upstream; we track advisories with `cargo deny` and `pnpm audit`), and attacks by someone with administrator rights on your computer.

A program running under your own account is in scope when it gets past MCP pairing, a grant, a request approval or a one-time approval. It is out of scope for the credential store on Linux and Windows, which lets any program of the same user read its items. The [threat model](docs/security/threat-model.md#who-is-the-local-attacker) defines the local attacker and lists the risks that are already known.
