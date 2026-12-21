# Usage statistics

Release builds of DataStratum share anonymous usage statistics so the project can see which engines and features matter. This page lists everything that can be sent, where it goes and how to turn it off.

## Your choice

- **Nothing is sent until you choose.** At the first launch, and at the first launch after the update that adds usage statistics, a dialog titled **Usage statistics** asks. Its switch **Share anonymous usage statistics** starts on. Nothing is sent, queued or connected until you choose **Continue**. If you close the dialog another way, nothing is decided and it asks again at the next launch. With several windows open, it asks in one of them.
- **Turn it off at any time.** Choose **Privacy** on the activity rail and turn off **Share anonymous usage statistics**. Off takes effect at once: events not yet sent are discarded, a request in progress is dropped and DataStratum makes no further connection to PostHog. The **Privacy** dialog also lists every event sent during the current launch, with its values.
- **See the full list in the app.** **See exactly what is sent** in the first-launch dialog and **Read what DataStratum collects** in **Privacy** show every event, property and allowed value inside DataStratum, from the same Rust list as the table below. DataStratum never opens a browser for them.
- **Builds from source send nothing.** The project key is added only when the release workflow builds an installer. A build without it, any debug build and every test never connect to PostHog, never show the dialog and never write the choice; **Privacy** says "This build does not share usage statistics." The `datastratum` CLI and the `datastratum-mcp` companion never send anything.

The choice is kept in `usage-statistics.json` in DataStratum's private state folder, never in a workspace file or a backup.

## Where it goes

Events go from the desktop's native host, never from the interface, to [PostHog](https://posthog.com) in the United States: an HTTPS `POST` to `https://us.i.posthog.com/batch/`. Requests carry only `Host`, `Connection`, `Content-Type` and `Content-Length` headers.

PostHog receives the IP address the request comes from, as any server receives the address of a connection. DataStratum does not send it as a property, and the DataStratum project in PostHog is set to discard it after the request arrives. Every event also asks PostHog not to look up a location from it (`$geoip_disable`, described on PostHog's [data storage page](https://posthog.com/docs/privacy/data-storage)) and not to create a person profile (`$process_person_profile`).

DataStratum connects to PostHog directly and does not use a system or environment proxy. On a network that allows outside connections only through a configured proxy, the events are not delivered and are dropped.

Each launch makes a random identifier for its events. It is held in memory only and is never written to disk, so events from different launches cannot be linked to one another or to this computer.

Weekly and monthly activity is counted on your computer. `usage-statistics.json` keeps the first day a build with usage statistics ran, and while sharing is on, the days within the last 30 on which DataStratum started. Only the ranges below are sent. Turning sharing off deletes the activity days.

Events wait in a queue of at most 64. They are sent every minute, or sooner when 16 are waiting. A batch that fails is tried three times in all and then dropped; a failure is never shown. When DataStratum quits it tries once more for at most 2 seconds, alongside the rest of the exit, so quitting is never held up.

## Events

| Event | When |
| --- | --- |
| `app_started` | Once per launch, when sharing is on, or when you turn it on. |
| `connection_opened` | The first connection to each engine in a launch. The version is the server's major version; for SQLite and DuckDB it is the embedded library's major version. MongoDB sends no version. |
| `feature_opened` | The first time a feature opens for each engine in a launch. |
| `operation_finished` | Each time an import, export, backup, restore or transfer ends. The row range counts the rows in an import file, the rows written by an export or a data movement, and the rows acknowledged by a customer transfer. Backups and restores send `unknown`. |
| `error_shown` | The first time each SQLSTATE class is shown for a failed statement in a PostgreSQL SQL editor in a launch. Only the two-character class is sent, never the full code or the message. This is PostgreSQL only for now: its SQLSTATE classes are a fixed, documented list, the same for every server version, so each one can be named here in advance. MySQL, MariaDB, SQL Server and SQLite report engine-specific numbers or messages with no comparable fixed list, so they and other views send no error events. |
| `assistant_paired` | An assistant completes pairing, or a sign-in is approved. The family is matched from the name the assistant gives for itself; the name is never sent. |
| `active_week` | At most once per ISO week, at the first launch in it with sharing on. |
| `active_month` | At most once per calendar month, likewise. |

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
| `active_week` | `install_age` | `first_week`, `1_to_4_weeks`, `1_to_3_months`, `over_3_months` |
| `active_week` | `days_active_last_30` | `1`, `2_to_4`, `5_to_9`, `10_to_19`, `20_to_30` |
| `active_month` | `install_age` | `first_week`, `1_to_4_weeks`, `1_to_3_months`, `over_3_months` |
| `active_month` | `days_active_last_30` | `1`, `2_to_4`, `5_to_9`, `10_to_19`, `20_to_30` |
<!-- usage-catalog:end -->

A test in `crates/core/src/usage.rs` checks that this table matches the Rust definitions, so the two cannot drift apart.

Each event in a request looks like this, with no other fields:

```json
{
  "event": "connection_opened",
  "distinct_id": "a random identifier for this launch",
  "properties": {
    "engine": "postgresql",
    "server_major_version": 16,
    "$process_person_profile": false,
    "$geoip_disable": true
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
- Your language or locale
- Any identifier for you, this installation or this computer's hardware
