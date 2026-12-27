# Usage statistics

Release builds of DataStratum share usage statistics so the project can see which engines and features matter. They carry a random ID for this installation, not your name or your data. This page lists everything that can be sent, where it goes, what PostHog keeps and how to turn it off or reset the ID. The [privacy policy](../PRIVACY.md) covers the rest: what stays on your computer and what leaves it only when you choose.

## Your choice

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/privacy-dark.png">
  <img src="images/privacy-light.png" width="1280" alt="Privacy settings with optional usage statistics turned off.">
</picture>

- **Nothing is sent until you choose.** At the first launch, and at the first launch after the update that adds usage statistics, a dialog titled **Usage statistics** asks. Its switch **Share usage statistics** starts on. Nothing is sent, queued or connected until you choose **Continue**. If you close the dialog another way, nothing is decided and it asks again at the next launch. With several windows open, it asks in one of them.
- **Turn it off at any time.** Choose **Privacy** on the activity rail and turn off **Share usage statistics**. Off takes effect at once: the installation ID is deleted from your computer, events still waiting are discarded, a request under way is abandoned and DataStratum makes no further connection to PostHog. A request that had already been written to the connection may still reach PostHog and be stored; it holds only events recorded while sharing was on. The **Privacy** dialog also lists every event sent during the current launch, with its values.
- **See the full list in the app.** **See exactly what is sent** in the first-launch dialog and **Read what DataStratum collects** in **Privacy** show every event, property and allowed value inside DataStratum, from the same Rust list as the table below. DataStratum never opens a browser for them.
- **Builds from source send nothing.** The project key is added only when the release workflow builds an installer. A build without it, any debug build and every test never connect to PostHog, never show the dialog, never make an ID and never write the choice; **Privacy** says "This build does not share usage statistics." The `datastratum` CLI and the `datastratum-mcp` companion never send anything.

## The installation ID

Every event carries one random ID for this installation, as PostHog's `distinct_id`. It lets the project count installations and see which features are used together, without knowing who you are.

- **What it is.** A version 4 UUID made from your operating system's random source at the moment you turn sharing on: when you choose **Continue** with the switch on, or turn the switch on in **Privacy**. Nothing about your computer or about you goes into it: no serial number, network address, machine or host name, user name, path or disk ID, and no time. IDs are not derived from each other or from the computer.
- **Where it is.** In `usage-statistics.json` in DataStratum's private state folder, alongside the choice, and in each request sent to PostHog. The file is written readable and writable by your user account only; this protection was checked on macOS only, and on Windows it rests on the permissions of the local app-data folder, which have not been verified. The **Privacy** dialog shows the ID so you can quote it. It is not written to logs, the activity journal, workspace files, backups, exports, the analytics workspace, AI context, assistant tool answers or the CLI.
- **When it exists.** Only while sharing is on. There is none while the question is undecided, while sharing is off, or in a build without the project key.
- **Reset it.** **Reset ID** in **Privacy** replaces it with a new, unrelated one at once. Events not yet sent under the old ID are discarded, so no request mixes the two. The new ID's first event comes soon after the old ID's last, from the same IP address, so PostHog could link the two. One launch makes at most five IDs, counting the one made when sharing is turned on; after that, **Reset ID** and turning sharing on again are refused until DataStratum restarts.
- **Turning sharing off** deletes the ID from your computer. Turning sharing on again later makes a new, unrelated one.
- **What PostHog already holds stays there.** Turning sharing off or resetting the ID deletes nothing that PostHog already received. Events are kept for **1 year** on the DataStratum project's current PostHog plan. They are stored without a person profile, and it is not yet known whether PostHog lets the project delete them by installation ID. If you ask, the project will delete the events under your ID if PostHog allows it; otherwise they expire when the year ends. To ask, open **Issues → New issue → Request a maintainer contact** in the DataStratum repository and ask for a private channel. The request itself and your GitHub user name are public, so do not put the ID in the issue. Once a maintainer answers with a private channel, send the ID shown in **Privacy** there. Sending it links the ID to whatever name or address you use on that channel.

The choice and the ID are kept in `usage-statistics.json`, never in a workspace file or a backup. The file holds nothing else.

## Where it goes

Events go from the desktop's native host, never from the interface, to [PostHog](https://posthog.com) in the United States: an HTTPS `POST` to `https://us.i.posthog.com/batch/`. Requests carry only `Host`, `Connection`, `Content-Type` and `Content-Length` headers.

**Country, and nothing finer.** DataStratum sends no location, locale, time zone or language. The request reaches PostHog from your IP address, as any connection does. PostHog looks up the location of that address; the DataStratum project keeps the country and continent and drops the city, region, postal code, coordinates and time zone before events are stored, and the IP address itself is not stored. Every event also asks PostHog not to create a person profile (`$process_person_profile`).

These two settings live in the DataStratum project on PostHog's side, not in DataStratum: the app cannot enforce them. [RELEASING.md](../RELEASING.md) lists them as a check before each release:

- **Discard client IP data** is on.
- A filter drops the city, region, postal code, coordinates and time zone, keeping country and continent.

**No proxy.** DataStratum connects to PostHog directly and does not use a system or environment proxy. On a network that allows outside connections only through a configured proxy, the events are not delivered and are dropped.

Events wait in a queue of at most 64. They are sent every minute, or sooner when 16 are waiting. A batch that fails is tried three times in all and then dropped; a failure is never shown. When DataStratum quits it tries once more for at most 2 seconds, alongside the rest of the exit, so quitting is never held up.

## Events

| Event | When |
| --- | --- |
| `app_started` | Once per launch while sharing is on, and again when you turn sharing on or reset the ID. |
| `connection_opened` | The first connection to each engine in a launch, and again after a reset. The version is the server's major version; for SQLite and DuckDB it is the embedded library's major version. MongoDB sends no version. |
| `feature_opened` | The first time a feature opens for each engine in a launch. |
| `operation_finished` | Each time an import, export, backup, restore or transfer ends. The row range counts the rows in an import file, the rows written by an export or a data movement, and the rows acknowledged by a customer transfer. Backups and restores send `unknown`. |
| `error_shown` | The first time each SQLSTATE class is shown for a failed statement in a PostgreSQL SQL editor in a launch. Only the class is sent, as one of the 18 named two-character classes listed below or `other` for any other code, never the full code or the message. This is PostgreSQL only for now: its SQLSTATE classes are a fixed, documented list, the same for every server version, so each one can be named here in advance. MySQL, MariaDB, SQL Server and SQLite report engine-specific numbers or messages with no comparable fixed list, so they and other views send no error events. |
| `assistant_paired` | An assistant completes pairing, or a sign-in is approved. The family is matched from the name the assistant gives for itself; the name is never sent. |

Every property and every value an event can carry:

<!-- usage-catalog:start -->
| Event | Property | Allowed values |
| --- | --- | --- |
| `app_started` | `app_version` | major.minor.patch of this build, without any pre-release suffix |
| `app_started` | `os` | `macos`, `windows`, `linux`, `other` |
| `app_started` | `os_major_version` | the macOS major version, a whole number from 0 to 999; null on Windows, Linux and other systems |
| `app_started` | `arch` | `x86_64`, `aarch64`, `other` |
| `connection_opened` | `engine` | `postgresql`, `mysql`, `mariadb`, `sqlserver`, `sqlite`, `mongodb`, `redis`, `valkey`, `duckdb` |
| `connection_opened` | `server_major_version` | the server's major version, a whole number from 0 to 999, or null when it is not known |
| `feature_opened` | `feature` | `table_data`, `sql_editor`, `query_builder`, `import`, `export`, `backup`, `restore`, `transfer`, `schema_comparison`, `migration`, `diagram`, `schedules`, `ai_context`, `assistant_access`, `analytics` |
| `feature_opened` | `engine` | `postgresql`, `mysql`, `mariadb`, `sqlserver`, `sqlite`, `mongodb`, `redis`, `valkey`, `duckdb` |
| `operation_finished` | `kind` | `import`, `export`, `backup`, `restore`, `transfer` |
| `operation_finished` | `engine` | `postgresql`, `mysql`, `mariadb`, `sqlserver`, `sqlite`, `mongodb`, `redis`, `valkey`, `duckdb` |
| `operation_finished` | `outcome` | `completed`, `cancelled`, `failed`, `unknown` |
| `operation_finished` | `rows` | `none`, `1_to_10k`, `10k_to_1m`, `1m_to_100m`, `over_100m`, `unknown` |
| `operation_finished` | `duration` | `under_1s`, `1s_to_10s`, `10s_to_1m`, `1m_to_10m`, `10m_to_1h`, `over_1h` |
| `error_shown` | `engine` | `postgresql`, `mysql`, `mariadb`, `sqlserver`, `sqlite`, `mongodb`, `redis`, `valkey`, `duckdb` |
| `error_shown` | `sqlstate_class` | `01`, `08`, `0A`, `22`, `23`, `25`, `28`, `3D`, `3F`, `40`, `42`, `53`, `54`, `55`, `57`, `58`, `P0`, `XX`, `other` |
| `assistant_paired` | `assistant` | `claude_desktop`, `claude_code`, `codex`, `cursor`, `vs_code`, `windsurf`, `other` |
<!-- usage-catalog:end -->

A test in `crates/core/src/usage.rs` checks that this table matches the Rust definitions, so the two cannot drift apart.

Each event in a request looks like this, with no other fields:

```json
{
  "event": "connection_opened",
  "distinct_id": "the installation ID, for example 3f1d6c2e-8b7a-4c5d-9e0f-1a2b3c4d5e6f",
  "properties": {
    "engine": "postgresql",
    "server_major_version": 16,
    "$process_person_profile": false
  }
}
```

The request body is `{"api_key": "<project key>", "batch": [ ...events ]}`. The project key identifies the DataStratum project to PostHog and is public by design.

## Never sent

None of these is sent in any field:

- SQL or query text
- Names of servers, databases, schemas, tables or columns
- Hosts, ports, user names or file paths
- Row data, values or error messages
- Connection, profile, workspace or session identifiers, or how many connections you have
- Your language, locale or time zone
- Your name or email, or any ID taken from this computer or its hardware
