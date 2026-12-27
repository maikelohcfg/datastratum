# DataStratum privacy policy

Last changed on 27 December 2026.

This policy covers the DataStratum desktop app: the installers on the project's [Releases page](https://github.com/maikelohcfg/datastratum/releases) and the DataStratum package in the Microsoft Store. Both come with the `datastratum` command-line tool and the `datastratum-mcp` companion. DataStratum is published by the DataStratum project, which the repository owner, [maikelohcfg](https://github.com/maikelohcfg) on GitHub, maintains.

## In short

- Your connections, passwords, queries and results stay on your computer. DataStratum has no account and no server of its own.
- On its own, DataStratum connects to exactly one outside service: PostHog in the United States, for usage statistics. A release build asks before it sends anything, and you can turn this off at any time.
- Everything else that leaves your computer goes where you send it: to your own databases, to an AI provider you set up, to an assistant you connect, or to a file you save.

## What stays on your computer

DataStratum keeps its own data in a private folder for your user account, named `org.datastratum.desktop` inside the operating system's local application-data folder.

- **Connections.** Saved connection settings are stored in `profiles.sqlite` in that folder. The folder is readable by your user account only.
- **Passwords and keys.** These are stored in the operating system's credential store: the macOS Keychain, the Windows Credential Manager or the Linux Secret Service. You can instead keep a secret for the current session only, which is never written down. You type a password into a native dialog of DataStratum's own, and the app's web interface never receives it.
- **Activity.** The activity journal (`activity.sqlite`) records which operations ran, when, and how many rows they changed. It stores no SQL text and no values.
- **Query history.** It is off until you turn it on for a connection. It keeps templates of your queries with the literal values removed, for 1, 7 or 30 days, as you choose.
- **Drafts.** SQL drafts are kept only when you choose to keep one.
- **Interface settings.** The app's interface keeps some settings in the web view's own storage on this computer. These are the theme, the panel layout and widths, keyboard shortcuts, SQL time limits per saved connection, and the page size and column layout of each table, stored under hashed keys.
  - **Diagram positions.** Diagram box positions are stored with each table's schema and name, under the database name and either the saved connection's ID or the file path.
  - **Assistant names.** To avoid repeating a notice, it keeps the names of assistants whose requests it has already announced.
  - **Open windows.** While a window is open, it also keeps a pending schema snapshot's session and schema name, and counters for paged reads.
  - None of this leaves your computer.
- **Results.** Results are held by the app while your session is open, in memory and in private temporary files. They leave your computer only in the ways listed under [What leaves your computer only when you choose](#what-leaves-your-computer-only-when-you-choose).

The choice about usage statistics and the installation ID are kept in `usage-statistics.json` in the same folder. This is described [below](#usage-statistics).

## Connections DataStratum makes on its own

**Usage statistics to PostHog** are the only connection DataStratum makes without being asked. There is no update check, licence check or crash report, and no other outside service.

- **The interface is locked down.** The app's interface may not load content from, or connect to, any outside address.
- **DuckDB does not download.** The bundled DuckDB engine is set not to install or load extensions on its own.
- **The assistant endpoint stays local.** The endpoint for assistants that sign in over HTTP listens only on this computer, and it is off until you turn it on.

**Your operating system is separate.** The operating system and its web view component are not part of DataStratum. They follow their own settings. The web view is WebView2 on Windows and WebKit on macOS and Linux.

## What leaves your computer only when you choose

- **Your databases.** DataStratum connects to the servers and files you choose, directly or through an SSH host you set up. What it reads and writes there is what you ask for.
- **AI providers.** The assistant is optional. Each request it sends to a model is shown to you before it is sent.
  - Providers that send data off this device are labelled **Leaves this device**.
  - A model list is fetched only when you choose **Load models**.
  - If you use the Codex app server, DataStratum starts your own Codex CLI, which handles its connection to OpenAI under your Codex account.
- **Assistants connected over MCP.** An assistant such as Codex or Claude Code gets nothing until you pair it, or until you choose to trust it. Neither pairing nor trust shares a database: you then choose what the assistant may see.
- **Exports and backups.** These go to the files you choose.
- **Online help.** F1 and the short instructions work locally. If you choose **Open guide in browser**, DataStratum gives your browser a public GitHub Pages address for that topic. It adds no connection details, identifiers, SQL, error messages or data. The browser requests the page from GitHub. [GitHub Pages logs visitor IP addresses for security](https://docs.github.com/en/pages/getting-started-with-github-pages/what-is-github-pages). Guide search runs locally in your browser.

## Usage statistics

Release builds of DataStratum, from the Releases page and from the Microsoft Store, share usage statistics with [PostHog](https://posthog.com) in the United States. The statistics show which engines and features are used.

**Asking first.**
- At the first launch, a dialog shows what is sent and what is never sent. Its switch **Share usage statistics** starts on.
- Nothing is sent, queued or connected until you choose **Continue**.
- If you close the dialog any other way, nothing is decided, and it asks again at the next launch.

**What is sent.**
- A random ID for this installation, with every event.
- When the app starts: its version, the operating system, the macOS major version on a Mac, and the processor architecture.
- When a connection opens: the database engine and the server's major version.
- When a feature opens: which feature, and for which engine.
- When an import, export, backup, restore or transfer finishes: its kind, the engine, whether it completed, was cancelled, failed or ended unknown, and its row count and duration in ranges.
- When a PostgreSQL error is shown: its class, as one of 18 named SQLSTATE classes, such as `23` for an integrity constraint violation or `42` for a syntax error or access rule violation, or `other` for any other code.
- When an assistant is paired: which kind of assistant it is, such as Claude Code, Codex or Cursor, or "other".

The [usage statistics page](docs/usage-statistics.md) lists every event and every value it can take. The app shows the same list under **Privacy**, built from the same list in the code.

**What is never sent.**
- SQL or query text.
- Names of servers, databases, tables or columns.
- Hosts, user names or file paths.
- Row data or error messages.
- Your language, locale or time zone.
- Your name or email address.
- Any ID taken from your computer.

**The installation ID.**
- It is a random number, made from your operating system's random source when you turn sharing on. Nothing about you or your computer goes into it.
- **Privacy** shows it, and **Reset ID** replaces it with a new one.
- A new ID's first event comes soon after the old ID's last, from the same IP address, so PostHog could link the two.

**Your country.**
- DataStratum sends no location.
- PostHog sees your IP address with each request, as any server you connect to does, and works out your country from it.
- The DataStratum project on PostHog is set to keep the country and continent, to drop the city, region, postal code, coordinates and time zone, and not to store the IP address.
- Every event also asks PostHog not to create a person profile.
- These settings are made in PostHog, not in the app. The project checks them before each release.

**How long PostHog keeps events.** Events are kept for 1 year on the project's current PostHog plan.

**Turning it off.**
- Choose **Privacy** on the activity rail and turn off **Share usage statistics**.
- The installation ID is deleted from your computer at once. Events not yet sent are discarded, and DataStratum makes no further connection to PostHog.
- A request that was already on its way may still arrive.
- Turning sharing off does not delete what PostHog already holds.

**Asking for deletion.** Events are stored without a person profile, and it is not yet known whether PostHog lets the project delete them by installation ID. If you ask, the project will delete the events under your ID if PostHog allows it; otherwise they expire when PostHog's retention ends. To ask, open **Issues › New issue › Request a maintainer contact** in the [DataStratum repository](https://github.com/maikelohcfg/datastratum/issues) and ask for a private channel.
- The request and your GitHub user name are public, so do not put the ID in the issue.
- Send the ID once a maintainer answers. Sending it links the ID to the name or address you use there.

**Builds that send nothing.**
- A build you make from source sends nothing and does not show the dialog.
- The `datastratum` command-line tool and the `datastratum-mcp` companion never send usage statistics.

## Downloads and the Microsoft Store

GitHub serves the downloads from the Releases page, and Microsoft runs the Microsoft Store. Each handles your download or installation under its own privacy statement. DataStratum itself sends nothing about how you got it.

## Changes to this policy

This policy lives in the DataStratum repository, and it changes only through a pull request there. You can read every earlier version in the file's history. The date at the top is the date of the last change.

## Contact

Ask questions about this policy in the [issue tracker](https://github.com/maikelohcfg/datastratum/issues). To raise something in private, use the route in the [security policy](SECURITY.md#reporting-a-vulnerability). You can either report privately on the repository's **Security** tab, or open **Request a maintainer contact** to ask for a private channel.
