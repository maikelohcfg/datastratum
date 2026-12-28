# Documentation

DataStratum 0.1.x is a technical preview. These pages describe the code in this repository. Nothing here claims more than the [verification records](verification/README.md) show.

## Use DataStratum

[Search the illustrated user guide](https://maikelohcfg.github.io/datastratum/) or [read it here](guide/README.md). To update the site, see [Maintaining the guide](maintaining-the-guide.md).

| Page | Read it to |
| --- | --- |
| [Getting started](getting-started.md) | Try the desktop with the temporary sample shop. No server or SQL needed. |
| [DataStratum on YouTube](https://www.youtube.com/@DataStratum-desktop) | [Choose a playlist](guide/README.md#video-tutorials) or watch a short demo of a single task. |
| [Desktop guide](guide/README.md) | Connect to a database, run SQL, edit rows, export, transfer, compare schemas, back up and use the assistant, one page per task. |
| [CLI](../apps/cli/README.md) | Run queries, schema snapshots and saved jobs from a terminal. |
| [AI integrations](ai-integrations.md) | Connect an MCP client such as Codex or Claude Code, and choose what it may see and do. |
| [Example workspaces](../examples/workspaces/README.md) | See how a portable workspace stores saved queries, connection references and jobs. |
| [Formatter plugins](plugin-development/README.md) | Build a local plugin that formats a result page. |
| [Privacy policy](../PRIVACY.md) | See what stays on your computer, what leaves it and how to turn usage statistics off. |
| [Usage statistics](usage-statistics.md) | See every event and value a release build can send. |

## Check what works

| Page | Contents |
| --- | --- |
| [Engine compatibility](verification/engine-compatibility.md) | The server versions tested and the workflows each engine supports. |
| [Known limits](verification/limits.md) | Size bounds, unsupported cases and untested platforms. |
| [Platforms and performance](verification/release-candidate.md) | Installers, operating systems, release scenarios and measurements. |
| [Verification guide](verification/README.md) | What CI runs and how to repeat each check. |
| [Roadmap](../ROADMAP.md) | What comes next and what is out of scope. |
| [Changelog](../CHANGELOG.md) | Changes by version. |

## How it is built

| Page | Contents |
| --- | --- |
| [Architecture](architecture.md) | Which code owns what, the trust boundaries and how a request flows. |
| [Threat model](security/threat-model.md) | Each trust boundary and the control that protects it. |
| [Architecture decisions](adr/README.md) | The recorded decisions and their reasons. |
| [Driver development](driver-development.md) | How engines are implemented and how to add one. |
| Crate notes | [PostgreSQL](../crates/postgres/README.md), [MySQL and MariaDB](../crates/mysql/README.md), [SQL Server](../crates/sqlserver/README.md), [SSH routes](../crates/ssh/README.md), [desktop dialogs and tunnels](../crates/desktop-native/README.md), [credentials](../crates/credentials/README.md), [AI providers](../crates/ai-provider/README.md), [MCP companion](../crates/mcp-bridge/README.md) |

## Contribute

| Page | Contents |
| --- | --- |
| [Contributing](../CONTRIBUTING.md) | Set up a checkout, run the checks and open a pull request. |
| [Fixtures](../fixtures/README.md) | Disposable databases and files for tests. |
| [Scripts](../scripts/README.md) | The driver, desktop and package checks. |
| [Linux smoke tests](../infrastructure/linux-smoke/README.md) | Running the Debian package in a container. |
| [Design guidelines](design-guidelines.md) and [brand](brand.md) | Palette, layout, wording and the logo. |
| [Releasing](../RELEASING.md) and [release setup](release-setup.md) | How a release is built, checked and published. |
| [Security policy](../SECURITY.md), [governance](../GOVERNANCE.md) and [code of conduct](../CODE_OF_CONDUCT.md) | Reporting vulnerabilities, how decisions are made and expected behavior. |
