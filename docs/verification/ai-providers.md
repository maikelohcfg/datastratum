# Provider-neutral AI providers

The assistant's reviewed requests can go to an OpenAI-compatible service, the Anthropic Messages API, the user's installed Codex CLI (experimental) or Ollama. Providers are configured in the desktop. Their API keys are entered in the native credential window and held by the operating system vault or for the session. The WebView receives a provider reference and a key status only. Models are listed from each provider; none are hardcoded. [Provider layer](../../crates/ai-provider/src/provider.rs) · [Wire formats](../../crates/ai-provider/src/wire.rs) · [Codex client](../../crates/ai-provider/src/codex.rs) · [Native registry](../../apps/desktop/src-tauri/src/ai_providers.rs) · [Settings dialog](../../apps/desktop/src/ai-provider-settings.tsx)

Every request is still the reviewed-disclosure exchange: the operator reviews the exact body, the native admission check runs immediately before those bytes are written, and one consent sends one request. A lost reply leaves delivery unconfirmed and is never retried. Off-device providers are labelled **Leaves this device** in the provider list, the recipient menu and each review. Codex is also labelled **Experimental**. The desktop's **Local providers only** setting removes every off-device route from the AI context and index review flows.

## Environment

macOS 27.2.1 (build 26B131) on arm64. Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Chromium 149.0.7827.55 (Playwright), Docker 29.9.2 (linux/arm64). Codex CLI 0.159.2. The fixture manager's `ai` profile ran `ollama/ollama:0.12.3@sha256:c622a7adec67cf5bd7fe1802b7e26aa583a955a54e91d132889301f50c3e0bd0` on 127.0.0.1:22008 with `qwen2.5:1.5b` (986 MB, ID `65ec06548149`), CPU inference inside Docker. Checked on 3 December 2026 on branch `claude/ai-providers-99a722`.

## What ran live

| Check | Recipient | Result |
| --- | --- | --- |
| OpenAI-compatible adapter, two-request tool flow through a recording loopback relay | Ollama 0.12.3 `/v1`, `qwen2.5:1.5b` | Passed. Model listed from `/v1/models`. The model called `describe_object` with the reviewed scope; the answer named `BIGINT` and `TIMESTAMP WITH TIME ZONE`. Delivered bodies matched the reviewed bodies byte for byte at **1,328 and 1,383 bytes**. No `Authorization` header on the keyless loopback route. |
| OpenAI-compatible streaming, usage and cancellation | same | Passed. 26 streamed text fragments, usage 35 input and 27 output tokens. A generation dropped after its first fragment used one connection and was not retried. |
| Codex tool flow | Codex CLI 0.159.2, `gpt-6.1-terra` (listed default of 9 models) | Passed. Codex called the offered `describe_object` dynamic tool once; the reviewed tool result produced `id: bigint` and `placed_at: timestamp with time zone`. |
| Codex command denial | same, test-only session with Codex's shell left enabled | Passed. Codex requested command approval; DataStratum answered `decline`; the marker file was not created and Codex reported that the command did not run. |
| Codex product configuration | same | Passed. With Codex's shell disabled, asked to run a command, Codex replied `NO_SHELL`; no approval was requested and nothing ran. |
| Native Ollama byte equivalence | Ollama 0.12.3 `/api/chat` | Identical. A logging proxy captured both `/api/show` checks and both chat bodies (1,306 and 1,305 bytes) from this branch and from base commit `a18ccbc`; all four requests were byte-identical. |
| Native Ollama answer check (`live_ollama`) | same | Failed on model output, not on the adapter. The 1.5B model on this CPU-only runtime described the columns as "integer" rather than `bigint`. The base commit timed out on the same second request. Earlier evidence for this test used Ollama 0.13.5 with Metal ([AI context evidence](postgres-ai-context.md)). |

The existing AI context flow still passes through its real entry point. `scripts/ai_context_acceptance.py` runs the actual Tauri commands against a disposable TLS PostgreSQL 16.16 server and an independent loopback recorder. In scripted mode it made 9 chat requests, and the reviewed and received bodies matched at 1,198 and 1,197 bytes. With `--ollama http://127.0.0.1:22008 --model qwen2.5:1.5b` it ran real local inference in 2 chat requests, and the reviewed and received bodies matched at 1,197 and 1,196 bytes. In both modes the source tables kept their rows, and the credential, private comment and source marker never left the device or reached durable state.

No live request was made to OpenAI, OpenRouter, LM Studio or Anthropic, and no real API key was used. Those adapters are verified against scripted loopback servers only.

## Scripted and unit checks

- `crates/ai-provider/tests/wire_formats.rs` (8 tests): OpenAI streamed tool call and streamed answer with exact request bytes, headers and `x-ratelimit-*` parsing; usage and rate limits through the generic interface; 401 and 429 errors reduced to stable codes without provider text; Anthropic streamed `tool_use` with `input_json_delta`, a mid-stream `overloaded_error` event reported as received, and an HTTP 429 `rate_limit_error` with `retry-after`; a truncated stream reported as incomplete; dropping a generation closes the socket with no retry; target validation; OpenAI and paginated Anthropic model listing; generic tool specs.
- The original disclosure tests (7) and unit tests pass unchanged, including the Codex version gate.
- Native registry (`apps/desktop/src-tauri/src/ai_providers/tests.rs`, 5 tests): keys gate availability and never appear in the settings file or the WebView reply; changing a provider's endpoint or type deletes its key; local-only hides off-device providers; drafts are validated natively; a configured OpenAI-compatible route sends exactly the reviewed bytes with `Authorization: Bearer` from the vault.
- Browser group `ai-providers`: add, edit and remove providers; the native key command receives only the provider ID; model listing from the provider and its redacted failure; the endpoint-change warning; local-only hiding; Codex labelled experimental with no key action; dialog fit at 1440, 820 and 390 px; focus returns to **AI providers…**; the reopened context offers the configured routes with **leaves this device** and **experimental** labels, and the review shows the Codex disclosure note. The existing `ai-context` and `index-proposal` groups pass with the new recipient fields.

## Reproducing the checks

```sh
python3 scripts/fixtures/manage.py init --port dev=22000 --port staging=22001 --port mysql=22002 --port mariadb=22003 \
    --port mssql=22004 --port mongo=22005 --port redis=22006 --port valkey=22007 --port ollama=22008 \
    --port bastion=22009 --port toxiproxy=22010 --port proxypg=22011
python3 scripts/fixtures/manage.py up --profile ai
docker exec "$(docker ps -qf name=ollama)" ollama pull qwen2.5:1.5b
DATASTRATUM_TEST_OPENAI_URL=http://127.0.0.1:22008/v1 DATASTRATUM_TEST_OPENAI_MODEL=qwen2.5:1.5b \
    cargo test --locked -p datastratum-ai-provider --test live_openai_compatible -- --ignored --nocapture --test-threads=1
DATASTRATUM_TEST_OLLAMA_URL=http://127.0.0.1:22008 DATASTRATUM_TEST_OLLAMA_MODEL=qwen2.5:1.5b \
    cargo test --locked -p datastratum-ai-provider --test live_ollama -- --ignored --nocapture
DATASTRATUM_TEST_CODEX=/absolute/path/to/codex \
    cargo test --locked -p datastratum-ai-provider --test live_codex -- --ignored --nocapture --test-threads=1
python3 scripts/ai_context_acceptance.py
python3 scripts/ai_context_acceptance.py --ollama http://127.0.0.1:22008 --model qwen2.5:1.5b
cargo test --locked -p datastratum-ai-provider
cargo test --locked -p datastratum-desktop ai_
pnpm desktop:build && pnpm desktop:test ai-providers ai-context index-proposal
python3 scripts/fixtures/manage.py down
```

## Limitations

- OpenAI, OpenRouter, LM Studio and Anthropic were not contacted. Their wire formats were checked against the official API references and exercised only against scripted servers. The Anthropic adapter sends `anthropic-version: 2023-06-01`.
- Codex is experimental. The app-server protocol is generated from the installed CLI and can change between releases; versions before 0.159 are refused. The review is exact for what DataStratum sends to Codex. Codex adds its own instructions and sends the request to OpenAI under the user's Codex account. DataStratum cannot observe that request. Codex's model wording for a declined command can mention an "automatic approval review"; the decline came from DataStratum's client.
- The native key sheet was changed for macOS, Linux and Windows. The macOS build was compiled and tested here. The Linux GTK sheet was compiled and linted for `x86_64-unknown-linux-gnu`, and Linux key storage ran against GNOME Keyring (see [Platform follow-up](#platform-follow-up)), but the GTK sheet itself was not opened. The Windows dialog was compiled and linted with `cargo xwin` only. Nobody opened the native sheet by hand.
- On Windows the Codex working directory is created in the user's temporary directory with inherited permissions. The 0700 mode applies only on Unix.
- The adapters connect directly. They do not use HTTP proxies, follow redirects or pool connections.
- A key read from the OS vault stays in process memory, zeroized when dropped, for the life of the application or until it is removed or its provider's endpoint changes. Each request copies it into the route that sends it.
- Codex's `read-only` sandbox blocks writes but does not confine reads; Codex runs as the user. DataStratum disables every Codex tool that can read files and declines every command or file-change request. The test-only denial session leaves the shell enabled, and its `untrusted` approval policy lets Codex auto-approve commands it considers safe there; the product configuration has no shell.
- The Codex executable is one DataStratum detects itself (`~/.local/bin`, `~/.cargo/bin`, `%APPDATA%\npm` on Windows, Homebrew and system locations, or the application's PATH) or one the operator picks with **Choose Codex executable…** in the native file dialog. It must be named `codex` (`codex.exe` on Windows, or npm's `codex.cmd`, which is resolved to the `codex.exe` it runs), be a regular file and, on Unix, be executable. A path from the WebView is never saved or started. The operator's choice is kept in the private settings file; like a detected executable it is started only while it passes the location check, so an edit to that file can name only a file that would also pass if it were found on PATH.
- The location check refuses an executable whose file or folders another account could change.
  - **What is started.** Symbolic links are resolved first, and the canonical file that was checked is what is started. Swapping a link on the way afterwards cannot change it. A saved provider keeps naming the path as found, so an update that moves the release a link points to does not invalidate it.
  - **Unix.** The check reads mode bits and ownership only; access control lists are not read. A macOS extended ACL, or a Linux POSIX ACL entry on a folder whose group bits show only the ACL mask, can grant write that the check does not see. The file, its folder and every folder above them must belong to the user or root.
  - **Unix exceptions.** None of them may be writable by others, with three exceptions:
    - Group write is accepted for root's group (gid 0) and, on macOS, `admin` (gid 80). Members of `admin` can already replace the root-owned files the check trusts, and Homebrew's folders on Apple Silicon are `admin`-writable. For gid 0 that holds only while the group has no member other than root, which the check assumes and does not read.
    - Group write is also accepted for a user private group: one named after the user, with no other listed members. Accounts whose primary group it is are not checked.
    - A sticky shared folder such as `/tmp` is accepted, but only above the executable's own folder.
  - **Windows.** The file and its folder may grant no write, add-file, delete, owner or DACL rights to anyone but the user, Administrators, SYSTEM or TrustedInstaller. The folders above them may grant no replacement rights to anyone else.
  - **Refusal.** The message names the folder at fault.
- Starting npm's `codex.exe` directly skips what npm's `codex.js` sets up: `CODEX_MANAGED_BY_NPM` and the vendored `rg` prepended to PATH. That affects only Codex's update hints and tools that DataStratum disables.
- Only the npm 10 `codex.cmd` layout (`node_modules\@openai\codex` beside the launcher) is resolved. pnpm, Bun and other launchers are refused with a message asking for `codex.exe`. Windows resolution and quoting were unit-tested on macOS against the same file layout and the C runtime splitting rules; they were not run on Windows.
- On Windows, Codex starts suspended, is placed in its kill-on-close job object and is then resumed, so everything it starts is in the job. If the job cannot be assigned or the thread cannot be resumed, the suspended process is killed and Codex is reported unavailable. This was compiled and linted with `cargo xwin`, not run.
- The full desktop flow through a configured OpenAI-compatible or Anthropic provider was exercised through the native registry and adapter, and in the browser with an instrumented bridge. No installed-package walkthrough was made.

## Platform follow-up

Branch `gaps/ai-providers`, checked on 3 December 2026.

| Platform | Ran | Only compiled |
| --- | --- | --- |
| macOS 27.2.1 arm64 | Whole workspace: fmt, both bindings checks, clippy with all features, tests excluding the desktop (350 passed, 115 ignored), desktop tests (137 passed, 37 ignored). New tests for npm `codex.cmd` resolution, Unix location refusal (file, folder, ancestors, sticky folders, symbolic links), the native Codex choice, and Windows command-line quoting checked against the C runtime splitting rules. `pnpm desktop:build` and the `ai-providers`, `ai-context` and `index-proposal` browser groups, including **Choose Codex executable…**. | — |
| Linux x86_64 (Debian 12.14 amd64 under Docker emulation on Apple Silicon, image `datastratum-linux-smoke-env:1.96.1-amd64`, GTK 3.24.38, GNOME Keyring 42.1) | Clippy for `datastratum-credentials`, `datastratum-ai-provider` and `datastratum-desktop` (default features), including the GTK key sheet. `datastratum-credentials` and `datastratum-ai-provider` tests, including the Codex process-group tests; the desktop `ai_providers` tests. In a private D-Bus session with a fresh unlocked GNOME Keyring collection: an AI provider key stored through the registry, read back by a new registry from the Secret Service, checked to carry its endpoint binding, and deleted (`provider_keys_round_trip_through_the_secret_service`); the credential vault lifecycle; locked, missing and unresponsive Secret Service states; and session-only mode with no Secret Service. | The GTK key sheet was not opened. |
| Windows x86_64 | — | `cargo xwin clippy --target x86_64-pc-windows-msvc --no-deps -p datastratum-ai-provider -p datastratum-desktop --all-targets --all-features -D warnings`: the new Windows code is clean (suspended start, job assignment and thread resume, raw command line, the ACL location check, the Codex file dialog). |

Two Linux Codex process tests first failed in the container because its PID 1 (`sleep infinity`) never reaps orphans, so a killed grandchild stayed a zombie. The tests now count a zombie as stopped.

The Linux container build and the Secret Service checks were run with:

```sh
docker run -d --name datastratum-gaps-linux-amd64 --platform linux/amd64 --cpus=8 --memory=9g \
    --mount type=bind,src=$SCRATCH,dst=/input,readonly \
    --mount type=bind,src=$PWD/target/duckdb-native/linux-amd64/libduckdb-linux-amd64.zip,dst=/work/target/duckdb-native/linux-amd64/libduckdb-linux-amd64.zip,readonly \
    --mount type=volume,src=datastratum-gaps-ai-amd64-target,dst=/work/target \
    datastratum-linux-smoke-env:1.96.1-amd64 sleep infinity
# $SCRATCH holds source.tar from `git ls-files -co --exclude-standard`, and the check and keyring scripts:
#   cargo clippy --locked --no-deps -p datastratum-credentials -p datastratum-ai-provider -p datastratum-desktop --all-targets -- -D warnings
#   cargo test --locked -p datastratum-credentials -p datastratum-ai-provider
#   cargo test --locked -p datastratum-desktop ai_providers
#   dbus-run-session: gnome-keyring-daemon --unlock (random password), then --start --components=secrets, then
#     <desktop test binary> --ignored --exact ai_providers::tests::provider_keys_round_trip_through_the_secret_service
#     <lifecycle test binary> --ignored --exact native_lifecycle
#   <lifecycle test binary> --ignored --exact isolated_secret_service_access
#   <lifecycle test binary> --ignored --exact unavailable_secret_service_offers_explicit_session_mode
```

### Review A fixes

An independent review found one major regression and six minor points. Each was handled in a new commit on `gaps/ai-providers`:
- **Homebrew refused on Apple Silicon (major).** A Homebrew-installed Codex was refused because Homebrew's folders are group-writable by `admin`. Group write by gid 0, and by `admin` (gid 80) on macOS, is now accepted. Test: `folders_writable_by_root_or_administrator_groups_are_accepted`, which runs `chown` to `admin` on macOS and to gid 0 on Linux and checks that `staff`/`daemon` group write is still refused.
- **Links swapped after the check.** The canonical file that was checked is started. Test: `the_checked_canonical_file_is_started_not_a_link_on_the_way` covers a folder link inside a world-writable folder and a `safe/codex -> open/hop -> real/codex` chain. The registry test checks that the route's endpoint is the canonical file.
- **Batch-file deny-list in the adapter.** The guard now requires the name to end in `.exe` once trailing dots and spaces are removed. Test: `only_exe_files_are_started_on_windows` covers `codex.cmd.`, `codex.cmd `, `codex.exe:stream` and others; it checks the name on every platform and runs `Live::start` with them only on Windows.
- **Lookup repeated per provider.** The Codex lookup now runs once per settings or route call, and route calls skip it when no Codex provider is configured.
- **Points recorded as limitations.** Unix ACLs (narrowed above), private-group primary members, and the npm `codex.js` environment.

What ran for these fixes:
- **macOS arm64:**
  - `datastratum-ai-provider` tests.
  - Desktop `ai_providers` tests: 19 passed. The `chown` to `admin` succeeded, so the case was not skipped.
  - Clippy `-D warnings` for both crates with all features.
- **Windows:** `cargo xwin clippy` for both crates. Only the pre-existing errors listed below remain; the same three were silenced for that run.
- **Linux x86_64:** in the same Debian 12 amd64 container, all of these passed:
  - Clippy for the credentials, provider and desktop crates.
  - The credentials and provider crate tests.
  - The desktop `ai_providers` tests: 19 passed. Both new tests ran unskipped as root, including the `chown` to gids 0 and 1.
  - The full Secret Service set again: provider key round trip, vault lifecycle, the isolated access states and session-only mode.

Pre-existing failures that this branch does not change:
- Off macOS, `--all-features` desktop test builds fail: `mcp_clients.rs` imports `hold_metadata` only on macOS, but the fixtures-gated test that calls it is compiled everywhere. Linux was therefore linted with default features.
- On Windows, clippy stops on the same `hold_metadata` import, an unused `mut` in `schedules/scratch.rs`, an unused import in `sqlite_file_ipc_tests.rs` and an unused fixtures function in `workspaces.rs`. For the Windows evidence above, the first three were silenced locally for one run and restored, so the rest of the desktop crate could be linted.
- On Linux, clippy flags an unnecessary cast in `crates/sqlite/src/private_fixture/stage.rs:45`.

## Review fixes

An independent review found two major issues, which the reviewer fixed (`d510984`, `7cf787b`), and several minor ones fixed on `ai-review-fixes`:

- Codex's unrequested-message backlog is capped at 4 MiB in total, as well as 4,096 messages. A scripted child that sent ten 512 KiB notifications failed with `codex_backlog_exceeded` (`codex::tests::unrequested_messages_are_bounded_by_bytes`).
- Codex runs in its own process group (a job object on Windows). On macOS, a scripted child left a `sleep` running. Dropping the session, and separately `terminate_codex_processes()` (called on `RunEvent::Exit`), stopped that grandchild and the group, and removed the working directory.
- Only the natively detected Codex executable can be saved, listed or started; another file named `codex`, the test binary, or an edited settings file is refused.
- **Local providers only** refuses model listing for off-device providers before any connection or key use; loopback listing is unaffected.
- Provider display names lose control, zero-width, line-separator and bidirectional formatting characters. The key sheet's Host line comes from the parsed connection URL, so it matches the Endpoint line (lower case, default port omitted; Unicode and percent-encoded hosts are refused at save).
