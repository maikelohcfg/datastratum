# AI provider adapters

A provider-neutral layer for reviewed AI requests. `ProviderDescriptor` and `Capabilities` describe a provider kind; `Target::list_models` lists models from the provider itself; `AiProvider::prepare` renders a `Conversation` (system text, messages, tool specs, output limit) into the exact bytes the operator reviews; `generate` sends those bytes once and reports streamed text, tool calls, usage, rate limits and refused abilities. Authentication is a separate argument to each call. Errors carry a stable code and a delivery state (`Unsent`, `Unconfirmed`, `Received`); provider error text is never surfaced. Dropping a generation cancels it. Nothing is retried, redirected or proxied.

| Kind | Wire format | Key | Notes |
| --- | --- | --- | --- |
| Ollama | `/api/chat`, one JSON object per line (`"stream":true`) | Optional bearer over HTTPS | Token counts from the final line; no rate limits |
| OpenAI-compatible | `{base}/chat/completions`, SSE with `stream_options.include_usage` | Bearer | OpenAI, OpenRouter, LM Studio, Ollama `/v1`; `x-ratelimit-*` headers |
| Anthropic | `/v1/messages`, SSE, `anthropic-version: 2023-06-01` | `x-api-key` | `anthropic-ratelimit-*` headers; `overloaded_error` |
| Codex (experimental) | `codex app-server` JSON-RPC over stdio | None (the user's own Codex login) | Tested with CLI 0.159.2 |

[OpenAI Chat Completions](https://platform.openai.com/docs/api-reference/chat) · [OpenAI streaming](https://platform.openai.com/docs/api-reference/chat-streaming) · [Anthropic Messages](https://docs.anthropic.com/en/api/messages) · [Anthropic streaming](https://docs.anthropic.com/en/docs/build-with-claude/streaming) · [Anthropic errors](https://docs.anthropic.com/en/api/errors) · [Anthropic rate limits](https://docs.anthropic.com/en/api/rate-limits) · [Codex app server](https://github.com/openai/codex/tree/main/codex-rs/app-server)

Plain HTTP is accepted only for a literal loopback IP, and only that counts as on-device. Codex is never on-device. A loopback Ollama or OpenAI-compatible target rejects `:cloud` and `-cloud` model names.

## Codex app server

The client was built against `codex app-server generate-json-schema` from CLI 0.159.2. It starts the configured executable with a cleared environment (an allowlist of home, user, path, locale, temporary-directory, certificate, proxy, `CODEX_HOME` and Windows system variables), stderr discarded, in a private empty temporary directory. The child gets its own process group. On Windows it starts suspended, is placed in a kill-on-close job object and only then resumes, so nothing it starts runs outside the job, and its arguments are quoted by `windows_command_line` for the C runtime rules rather than passed through `cmd.exe`; only a file whose name ends in `.exe`, after the trailing dots and spaces Windows ignores, is started, so a batch file never is. Dropping or cancelling a session, or `terminate_codex_processes()` at application exit, kills the whole group or job. Unrequested messages held while waiting for a response are capped at 4 MiB; beyond that the session fails with `codex_backlog_exceeded`. It disables Codex's shell, unified exec, apps, browser and computer use, image generation, memories, multi-agent, hooks, plugins, image viewing and tool suggestions, and overrides `mcp_servers`, `web_search` and `project_doc_max_bytes`. Threads start ephemeral with `sandbox: "read-only"` (which blocks writes but does not confine reads: Codex runs as the user), `approvalPolicy: "untrusted"` and `approvalsReviewer: "user"`. DataStratum's tools are registered as dynamic tools; their calls arrive as `item/tool/call` and complete a generation like any other tool call. Every command or file-change approval is answered `decline`, permission requests are granted nothing, elicitations are declined and unknown server requests are rejected. A completed item that used any other ability fails the generation, so with no reading tool enabled Codex cannot read files on DataStratum's behalf. `account/read` checks that Codex is signed in; DataStratum never reads Codex credential files. Versions older than 0.159, or a server that does not answer the protocol, are refused with `codex_incompatible`.

For Codex the reviewed body is the content-bearing `thread/start` and `turn/start` parameters, or the tool-result response. The thread ID and temporary working directory are filled in at dispatch. Codex adds its own instructions before contacting its provider, so the review is exact for what DataStratum sends to Codex but not for what Codex sends to OpenAI.

## Ollama

The first request contains the prompt, selected PostgreSQL identifiers and the schema of the single `describe_object` tool. The follow-up contains that history, the validated assistant tool call, and a role-bound tool result. A provider call ID, when present, is preserved in both messages. The byte count shown for review covers the full UTF-8 request body, including JSON escaping. Authentication is a native bearer header over HTTPS. [Ollama chat API](https://docs.ollama.com/api/chat) · [Ollama tool calling](https://docs.ollama.com/capabilities/tool-calling)

A draft turn (`Envelope::draft`) uses the same tool, scope, limits and messages. Only its system text differs: it asks for one PostgreSQL `SELECT` in a fenced block after the metadata result. Its final request offers no tool, so a statement can arrive only as text, and a tool call there is refused as `tool_denied`.

A multi-step turn (`explore::Exchange`) offers three fixed tools, `list_tables`, `describe_table` and `list_foreign_keys`, whose arguments are enumerated from the schema and tables the operator approved. A reply may hold one call. Its arguments are rewritten from the grant before they become history, and any other tool, schema, table or extra argument is refused as `tool_denied`. `observe` renders the next request from a typed result and cuts it to fit: 4 KiB per result and 12,288 bytes of results in a turn, with a `not_shown` count. A turn has at most six requests and four reads; the request that reaches either bound offers no tool. `follow_up` adds one further question to the same history.

`Envelope::send` and `Exchange::send` report reply text through `StreamEvent::Text` as it arrives, before the complete reply is validated, and return the validated reply with the adapter's usage and rate-limit report.

A loopback model capability check sends only the configured model name to `/api/show`. The adapter requires a local model description and the tools capability and rejects cloud-backed models. It connects directly to the configured address, ignores HTTP proxy settings and never follows redirects or retries. A local endpoint must be a trusted local service. Operators can also disable server-side cloud features with `OLLAMA_NO_CLOUD=1`. A team endpoint requires HTTPS and platform certificate verification. [Ollama local and cloud routing](https://docs.ollama.com/cloud)

`dispatch_checked` invokes the native admission check after establishing the chat connection and immediately before sending the reviewed bytes. Dropping the future closes its socket. Once writing begins, a disconnect leaves delivery unconfirmed. The adapter performs one request per consent. The native host owns grants, timing, cancellation and redacted audit events.

## Verification

The wire tests use disposable TCP listeners to compare the entire body against its reviewed string, reject remote aliases, refuse redirects, stop a stale dispatch and preserve delivery uncertainty. The OpenAI and Anthropic wire tests use scripted loopback servers for streamed text and tool calls, mid-stream errors, truncation, rate limits, authentication failures, cancellation and model pagination. Run them with `cargo test --locked -p datastratum-ai-provider`.

The optional model test runs two reviewed requests against an explicitly named, disposable loopback Ollama server. Its fixture defines three columns of `public.orders`. The native host integration covers reading those definitions from PostgreSQL.

```sh
docker run --rm -d --name datastratum-ai-context-ollama-v1 \
    -p 127.0.0.1::11434 -e OLLAMA_NO_CLOUD=1 \
    --tmpfs /root/.ollama:rw,nosuid,size=3g ollama/ollama:0.13.5
docker exec datastratum-ai-context-ollama-v1 ollama pull qwen2.5:1.5b
docker port datastratum-ai-context-ollama-v1 11434
DATASTRATUM_TEST_OLLAMA_URL=http://127.0.0.1:PORT \
    cargo test --locked -p datastratum-ai-provider --test live_ollama -- --ignored --nocapture
docker stop datastratum-ai-context-ollama-v1
```

The OpenAI-compatible adapter can be checked against the same kind of server's `/v1` endpoint; a loopback relay compares each reviewed body with the bytes delivered. The Codex test uses the operator's installed and signed-in CLI and makes a few short requests.

```sh
DATASTRATUM_TEST_OPENAI_URL=http://127.0.0.1:PORT/v1 DATASTRATUM_TEST_OPENAI_MODEL=qwen2.5:1.5b \
    cargo test --locked -p datastratum-ai-provider --test live_openai_compatible -- --ignored --nocapture --test-threads=1
DATASTRATUM_TEST_CODEX=/absolute/path/to/codex \
    cargo test --locked -p datastratum-ai-provider --test live_codex -- --ignored --nocapture --test-threads=1
```
