# Multi-step assistant turn over approved tables

**Explore related tables** lets the provider ask for more than one metadata read in a turn and lets the operator ask one follow-up question. The operator approves a schema and up to eight of its tables before the first request. Every request is shown byte for byte and sent once, on consent; every read needs its own **Allow**. There is no consent that covers a later request. [Provider exchange](../../crates/ai-provider/src/explore.rs) · [PostgreSQL reads](../../crates/postgres/src/ai_context/explore.rs) · [Desktop turn](../../apps/desktop/src-tauri/src/ai_context/explore.rs) · [Renderer](../../apps/desktop/src/ai-context-workspace.tsx) · [Desktop guide](../../apps/desktop/README.md#explore-related-tables-with-the-assistant)

![Review of a tool result and the next request, with the turn budget](ai-multi-step-renderer.png)

The image is the compiled renderer in headless Chromium at 1440 × 900 with the instrumented bridge of the `ai-explore` browser group. It is not a capture of the packaged application.

## Bounds

| Bound | Value |
| --- | --- |
| Provider requests in one turn, the follow-up included | 6 |
| Metadata reads in one turn | 4 |
| Tables the operator can approve | 8, all in the schema of the opened table |
| One tool result | 4,096 bytes |
| Tool results disclosed in one turn | 12,288 bytes |
| One request body | 32 KiB |
| One reply | 8,192 bytes, 512 output tokens requested |
| Follow-up questions | 1 |
| Time a turn stays open | 15 minutes |

The tools are fixed: `list_tables {schema}`, `describe_table {table}` and `list_foreign_keys {table}`. The request states the allowed argument values as an enumeration taken from the approval. A reply may hold one tool call. A call to any other tool, with any other argument, with extra arguments, or after the tools have been withdrawn ends the turn as `denied`. The tools are withdrawn from the request once four reads are used or the sixth request is reached, so the provider can then only answer. A result that does not fit is cut and states how many entries are not shown. Table lists hold at most 256 names and key lists at most 32 keys.

All reads run under `SET LOCAL ROLE ds_ai_meta` in a read-only repeatable-read transaction that is rolled back, on the assistant's own database session. They read catalog entries only: no rows, statistics or comments. `list_foreign_keys` names only validated keys between approved tables whose key columns `ds_ai_meta` holds `REFERENCES` on; keys that touch other tables are counted.

## Environment

macOS 27.2.1 (build 26B131) on arm64. Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Python 3.14.6, Chromium 149.0.7827.55 (Playwright), Docker 29.9.2 (linux/arm64). The disposable database was the acceptance script's TLS PostgreSQL 16.16 container (`postgres:16.16`, Debian 16.16-1.pgdg12+1). Checked on 3 December 2026 on branch `claude/awesome-northcutt-c8f616`.

The acceptance script adds three things to its fixture for this task: `REFERENCES (id)` on `public.customers` for `ds_ai_meta`; `public.order_notes`, which references `public.orders` and which `ds_ai_meta` can describe but the turn does not approve; and `public.payments`, which references `public.orders` and which `ds_ai_meta` cannot see. The turn approves `public.orders` and `public.customers`.

## What ran

| Check | Recipient | Result |
| --- | --- | --- |
| Desktop commands, scripted (`scripts/ai_context_acceptance.py`) | Scripted loopback Ollama-format provider, `fixture-tools` | Passed. One turn completed after six reviewed requests of 1,837, 2,123, 2,534, 2,840, 3,010 and 2,542 bytes, each received by the provider byte for byte and in order. Reads: `list_tables public` (100 bytes), `list_foreign_keys public.orders` (195), `describe_table public.customers` (101), then after the follow-up `describe_table public.orders` (226); 622 bytes of results in all. The sixth request offered no tools. The first answer and the follow-up answer were both returned. |
| What the results held, same run | same | The table list named `customers`, `order_notes` and `orders` and not `payments`. The key list named `orders_customer_id_fkey` to `public.customers` and reported one key outside the approved tables without naming `order_notes`. No request contained `order_notes` before the list was read, and none contained `payments` or the unshared column comment. |
| Activity, same run | Local activity journal | `first_reviewed`, `first_authorized`, `first_dispatched`; three times `tool_requested`, `tool_authorized`, `metadata_reviewed`, `metadata_authorized`, `metadata_dispatched`; `answered`, `followup_reviewed`, `followup_authorized`, `followup_dispatched`; one more five-event read; `completed`. The journal holds no prompt, result or reply text. |
| Refused scope, scripted | same | A review is refused for an empty table list, a table `ds_ai_meta` cannot see, a repeated table, a qualified name and a missing list. |
| Denied requests, scripted | same | `describe_table public.order_notes` (visible but not approved) and `run_sql` each ended the turn as `denied` with `tool_denied` after one request. A provider that asked for `list_tables` on every reply was denied on the fifth request, which had offered no tools. No read ran for a denied call. |
| Declined, kept, closed, replaced; scripted | same | **Decline** at a tool request ended as `declined`. Stopping at a result review ended as `kept` and the reviewed request could no longer be sent. Closing an answered turn, discarding a reviewed follow-up and replacing an answered turn with a new review each ended as `completed` with the answer kept; the discarded follow-up was not sent. |
| Result changed before sending, scripted | same | `REFERENCES (id)` on `public.customers` was revoked between the review of a `describe_table` result and **Send**. The turn ended as `stale` with no `metadata_dispatched` event, and the provider never received that body. |
| Explorer session, same run | PostgreSQL | The Explorer's backend process and its last query start were unchanged by the turns. Both source tables kept their rows. |
| Provider crate (`cargo test -p datastratum-ai-provider`) | Scripted OpenAI-compatible and Anthropic servers | Passed. The same exchange (tool call, result, answer, follow-up, out-of-scope call) sends its reviewed bytes on both wire formats, and the out-of-scope call is `tool_denied` with delivery `Received`. Unit tests cover the scope enumeration, each denied form, the read and request bounds, the byte budgets and cutting. |
| PostgreSQL reads | PostgreSQL 16.16, through the desktop commands above | Exercised by the scripted run only. There is no separate integration test of `tables.sql` and `keys.sql`. |
| Browser group `ai-explore` | Compiled renderer, instrumented bridge | Passed on darwin/arm64. Table selection and its limit of eight, the budget, each tool prompt and result review, the follow-up, denied and declined endings, and no overflow at 1440, 820, 390 and 360 px. |
| Desktop commands, real inference | Ollama 0.13.5, `qwen2.5:1.5b`, CPU in Docker | Passed once, with the machine quiet (load average under 5). The model was asked which column links `public.orders` to `public.customers`. It requested `list_foreign_keys public.orders` (195 bytes), answered correctly from the result, and after the follow-up question about the column's type answered without another read. That follow-up answer was wrong: it said `integer`; the column is `bigint`. Three reviewed requests of 1,924, 2,397 and 2,701 bytes were received byte for byte. Activity: the first three events, one five-event read, `answered`, the three follow-up events, `completed`. Reported usage: 3 requests, 1,507 input and 74 output tokens. `list_tables` and `describe_table`, the bounds, and every denied, declined, kept and changed-result case ran scripted only. |

The scripted run sends 36 chat requests in all; the live run sends 6. An earlier live run of the same tree completed the same turn and then failed a check in the acceptance script, which did not expect the `released` receipt that closing the context adds to its last turn. The script was corrected and both runs were repeated.

Formatting, workspace and desktop clippy, workspace and desktop tests, both bindings checks, `pnpm desktop:build` and the full browser suite also ran on this tree.

## Limitations

- Only PostgreSQL 16.16 ran. Other PostgreSQL versions, other engines, Linux and Windows were not run. No installed-package walkthrough was made; the commands ran through Tauri's test runtime and the renderer through the browser bridge.
- OpenAI-compatible and Anthropic formats ran against scripted servers in the provider crate only. No paid endpoint was called. The task is refused for Codex, where it was not exercised.
- A reply with two tool calls is refused rather than answered in part.
- The reviewed bytes say what the provider was given, not that its answer is right. In the live run the small model answered the follow-up from its own guess instead of asking for the column types.
- The provider sees the names of every table `ds_ai_meta` can describe in the schema once `list_tables` is allowed, including tables that were not approved for description. The prompt for that read names the schema only; the names themselves are shown in the result review, where the operator can keep the result on the device instead of sending it.
- Tables in another schema cannot be approved, so keys that cross schemas are only counted.
- The key order inside a tool result follows the build's JSON map ordering. It is stable within a build and is what the operator reviews; tests compare parsed values.
- A table list is cut at 256 names and to the 4 KiB result limit. A schema with more tables is reported with a count of those not shown.
- The first answer is part of the follow-up request and is shown in its review. Streamed text is on screen before a reply is validated, as described in [the streaming record](ai-reply-stream.md).
- A turn left open for 15 minutes expires. An answered turn that expires is recorded as completed with its answer.

## Review needed before merging

The author did not review this change independently. It adds a disclosure path and database reads, so it needs a reviewer other than its author:

- What a request may contain and what a reply may ask for: `crates/ai-provider/src/explore.rs` (system text, tool definitions, `accept`, `observe`, `follow_up`, the bounds and `fit`).
- The catalog reads and their role and privilege checks: `crates/postgres/src/ai_context/explore.rs`, `tables.sql` and `keys.sql`.
- Scope approval, the re-read before sending and the turn phases: `apps/desktop/src-tauri/src/ai_context/explore.rs`, the `Request::Explore` paths in `ai_context/exchange.rs`, and `ai_context_review`, `ai_context_followup`, `install` and `ai_context_stop` in `ai_context.rs`.

No credential, vault or statement-execution code was changed. The shared contract gained `AiContextEntry.table`, `AiContextEntry.tables`, `AiTurn.explore`, `AiTask::Explore`, the phases `answered`, `followupReview` and `followupSending`, `AiTool`, `AiToolRequest`, `AiRead`, `AiExplore` and four `MAX_AI_EXPLORE_*` constants; `ai_context_review` takes an optional `tables` argument and `ai_context_followup` is a new command. The activity journal accepts four new event names.
