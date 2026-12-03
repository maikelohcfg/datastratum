# Assistant query drafts

The assistant has a third task, **Draft a query**. The operator describes a query over up to three selected columns of one PostgreSQL table. The turn is the existing reviewed-disclosure exchange: the same exact-body reviews, the same single `describe_object` read under `ds_ai_meta`, one consent per request. Only the system text differs, and it is part of each reviewed body. When the reply is exactly one `SELECT` statement, the desktop shows it under **Drafted query** and **Open in SQL editor** places it in a new SQL editor tab as unsent text. The assistant runs nothing. [Draft check](../../apps/desktop/src-tauri/src/ai_context/draft.rs) · [Turn commands](../../apps/desktop/src-tauri/src/ai_context.rs) · [Envelope](../../crates/ai-provider/src/envelope.rs) · [Renderer](../../apps/desktop/src/ai-context-workspace.tsx) · [Desktop guide](../../apps/desktop/README.md#draft-a-query-with-the-assistant)

![Drafted query in the assistant tab](ai-draft-renderer.png)

The image is the compiled renderer in headless Chromium at 1440 × 900 with the browser group's instrumented bridge. It is not a screenshot of an installed package.

## Environment

macOS 27.2.1 (build 26B131) on arm64. Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Python 3.14.6, Chromium 149.0.7827.55 (Playwright), Docker 29.9.2 (linux/arm64, 12 CPUs). The disposable database was the acceptance script's TLS PostgreSQL 16.16 container. Ollama is not installed on this machine. Real inference ran in a disposable container, `ollama/ollama:0.13.5` (image ID `sha256:06bcee2967ce…`), published on a loopback port, CPU only, with `OLLAMA_NO_CLOUD=1` and `qwen2.5:1.5b` (986 MB, ID `65ec06548149`) copied from an existing local fixture volume; nothing was downloaded. Checked on 3 December 2026 on branch `claude/awesome-northcutt-c8f616`, based on `c78164c`.

## What ran

| Check | Recipient | Result |
| --- | --- | --- |
| Desktop commands, scripted (`scripts/ai_context_acceptance.py`) | Scripted loopback Ollama-format provider, `fixture-tools` | Passed. The draft turn's two reviewed bodies matched the received bodies byte for byte at **1,321 and 1,320 bytes**. The final request offered no tool. `sqlDraft` was `SELECT "id", "placed_at" FROM public.orders WHERE "customer_id" = $1 ORDER BY "placed_at" DESC LIMIT 20;` (104 bytes). The explain turn's bodies were unchanged at 1,198 and 1,197 bytes. 16 chat requests in all. |
| Activity journal for that turn | same | `first_reviewed, first_authorized, first_dispatched, tool_requested, tool_authorized, metadata_reviewed, metadata_authorized, metadata_dispatched, completed`: the receipts of any reviewed turn and no others. |
| Withheld replies, scripted | same | A fenced `DELETE FROM public.orders;` reply completed with `sqlDraft` null and the text shown. An explain turn that received the fenced `SELECT` reply had no draft. `ai_context_status` returned the draft for the completed turn and `ai_context_stop` cleared it. A `task` that disagreed with `indexQuery` was refused before any review. |
| Reply without the metadata read, scripted | same | A draft turn answered on the first request completed after one reviewed request with events `first_reviewed, first_authorized, first_dispatched, completed` and its statement offered. |
| Desktop commands, real inference (`--ollama … --model qwen2.5:1.5b`) | Ollama 0.13.5 `/api/chat`, `qwen2.5:1.5b`, CPU in Docker | Passed, with one path not reached. In 3 chat requests the explain turn's reviewed and received bodies matched at 1,197 and 1,258 bytes, and the model answered the draft turn's first request without asking for the metadata read. That reviewed body matched the received one at **1,404 bytes**. The turn completed with `first_reviewed, first_authorized, first_dispatched, completed`, and `sqlDraft` was `SELECT id, placed_at FROM public.orders WHERE customer_id = $1 ORDER BY placed_at DESC LIMIT 20;` (96 bytes). The two-request draft path did not run with real inference. See the note below. |
| Source data and durable state | both modes | Both source tables kept their rows. The password, private column comment and source marker were absent from every request and from every file under the application state directory. That directory also held no explain prompt text and no provider message. |
| Browser group `ai-draft` | Compiled renderer, instrumented bridge | Passed on darwin/arm64. See below. |

The live run passed three times in a quiet minute: once with an earlier wording of the system text (1,378 bytes, the same statement), once as recorded above, and once with a prompt that named `describe_object` (1,485 bytes; the model still skipped the read and left out the customer filter). The native code did not change after the recorded run; later changes were to scripted test cases and the renderer. Four later attempts on the final tree did not complete. Each stopped in the unchanged explain turn with the 120-second provider timeout and the outcome `uncertain`, while another build on this machine saturated the CPUs shared with the Ollama container; a four-token generation took 36 seconds then, against 4 seconds for a whole chat request before.

No request was made to OpenAI, Anthropic, OpenRouter or Codex, and no API key or Codex credential file was read.

## Scripted and unit checks

- `ai_context::draft::tests` (2 tests). Accepted: one fenced `sql`, `postgresql` or unlabelled block, CRLF line endings, a non-SQL block beside one SQL block, a bare statement and a `WITH … SELECT`. Withheld: `UPDATE`, `DELETE`, `DROP`, `TRUNCATE`, `INSERT`, two statements, `SELECT … INTO`, `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR KEY SHARE`, a data-changing `WITH`, `CALL`, `DO`, `COPY`, `EXPLAIN ANALYZE`, `VALUES`, `SET`, a literal containing `delete`, an incomplete statement, a `\copy` meta-command, a bidirectional override, a control character, a soft hyphen, tag characters, the Mongolian vowel separator and other format characters inside the statement, a line separator, a lone carriage return, a statement over 4,096 bytes, an empty reply, two SQL blocks, an unterminated block, a block labelled `python` and prose around a bare statement.
- `ai_context::exchange::tests::stale_status_cannot_reveal_an_earlier_answer_or_review`: a redacted receipt carries no draft.
- `crates/ai-provider` unit test `a_draft_turn_differs_from_an_explain_turn_only_in_its_system_text`, and wire test `a_draft_turn_sends_its_reviewed_bytes_on_both_http_wire_formats`: scripted OpenAI-compatible and Anthropic servers received exactly the reviewed bytes, the follow-up request carried no tool, and the reply was the fenced statement. The crate's 10 unit, 7 disclosure and 9 wire-format tests pass, these two included.
- Browser group `ai-draft`: the task menu and default prompt; `task: "draft"` and local-only in the native review call; two sends and one grant; the statement shown exactly as returned and as text (a literal `<img>` in the reply creates no element); no editor opened before the operator asks; no overflow at 1440, 1024, 820, 390 and 360 px; a failed editor open reported with the draft kept; **Open in SQL editor** opening one `query-1.sql` tab on the same session with the exact text and no `editor_start` or `editor_estimate` call; a `DELETE` reply with no editor action; a reply without the metadata read labelled as written from the selected names alone; and an unchanged explain turn. The full browser suite (`pnpm desktop:test`) passed on darwin/arm64 before the last renderer change, a one-sentence note; `ai-draft`, `ai-context` and `index-proposal` were rerun after it and passed.
- Repository checks on the final tree, all passing: `cargo fmt --all --check`; `cargo clippy --locked --workspace --exclude datastratum-desktop --all-targets --all-features -- -D warnings`; the same lint for `datastratum-desktop` with `--features fixtures`; `cargo test --locked --workspace --exclude datastratum-desktop`; `cargo test --locked -p datastratum-desktop --features fixtures` (132 passed, 87 ignored fixture cases); both `bindings -- --check` commands; `pnpm desktop:build`. Not run: the dependency, audit and license checks (no dependency changed) and the native packaging workflow.

## Reproducing the checks

```sh
python3 scripts/ai_context_acceptance.py
docker run -d --rm --name ds-ai-draft-ollama -e OLLAMA_NO_CLOUD=1 -p 127.0.0.1::11434 ollama/ollama:0.13.5
docker exec ds-ai-draft-ollama ollama pull qwen2.5:1.5b
python3 scripts/ai_context_acceptance.py --ollama "http://$(docker port ds-ai-draft-ollama 11434/tcp)" --model qwen2.5:1.5b
docker stop ds-ai-draft-ollama
cargo test --locked --workspace --exclude datastratum-desktop
cargo test --locked -p datastratum-ai-provider
cargo test --locked -p datastratum-desktop --features fixtures ai_context
pnpm desktop:build && pnpm desktop:test ai-draft ai-context index-proposal
```

The `docker exec … ollama pull` line downloads the model. This run copied it from a local volume instead.

## Limitations

- The check is on the reply's form, not its meaning, and it is not a security boundary. A `SELECT` can call a function that changes data. The statement is not planned or run, so it can name a column that does not exist or have the wrong meaning. The operator reviews it in the editor.
- A provider can answer the first request without asking for the metadata read. The statement is then written from the selected column names alone, without their types. The interface says so; the small local model did this on every live attempt.
- Opening the draft is a renderer action: the WebView passes the text it received from the native turn to the ordinary editor commands. No activity event records that a draft was opened, and the native side does not check that the editor received the same text.
- PostgreSQL only, one table, at most three columns, one turn. There is no agent loop, progressive discovery, follow-up question or streamed reply.
- The deny list also withholds harmless statements that contain `into`, `share`, `insert`, `update`, `delete` or `merge` as a whole word anywhere, including in a literal or comment.
- Codex was not exercised for this task. The OpenAI-compatible and Anthropic formats were exercised only against scripted servers. Linux and Windows were not run. No installed-package walkthrough was made; the renderer was driven in Chromium with an instrumented bridge and the native commands through the acceptance test.

## Review needed before merging

This change touches what is disclosed to providers and what the desktop does with a provider's reply. The author did not review it independently.

- New system text sent to providers for draft turns, and the `draft` flag on the envelope: `crates/ai-provider/src/envelope.rs`.
- Task routing in `ai_context_review`, and where `sql_draft` is set, returned and cleared: `apps/desktop/src-tauri/src/ai_context.rs`, `apps/desktop/src-tauri/src/ai_context/exchange.rs`.
- The reply check: `apps/desktop/src-tauri/src/ai_context/draft.rs`.
- The editor handoff, the only path from model text to a surface that can execute: `openAiDraft` in `apps/desktop/src/workbench.tsx` and `DraftedQuery` in `apps/desktop/src/ai-context-workspace.tsx`.

No credential, vault, connection or execution code was changed. No activity event was added. The shared contract gained `AiTask`, `AiTurn.task`, `AiTurn.sqlDraft` and `MAX_AI_SQL_DRAFT_BYTES`.
