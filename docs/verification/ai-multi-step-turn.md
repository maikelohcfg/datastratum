# Multi-step assistant turn over approved tables

**Explore related tables** lets the provider ask for more than one metadata read in a turn and lets the operator ask one follow-up question. The operator approves a schema and up to eight of its tables before the first request. Every request is shown byte for byte and sent once, on consent; every read needs its own **Allow**. There is no consent that covers a later request. The schema's table list is read only when the operator picks this task, and the decision on a `list_tables` read states that it names tables the operator did not approve, and how many. [Provider exchange](../../crates/ai-provider/src/explore.rs) · [PostgreSQL reads](../../crates/postgres/src/ai_context/explore.rs) · [Desktop turn](../../apps/desktop/src-tauri/src/ai_context/explore.rs) · [Renderer](../../apps/desktop/src/ai-context-workspace.tsx) · [Desktop guide](../../apps/desktop/README.md#explore-related-tables-with-the-assistant)

![Review of a tool result and the next request, with the turn budget](ai-multi-step-renderer.png)

The image is the compiled renderer in headless Chromium at 1440 × 900 with the instrumented bridge of the `ai-explore` browser group. It is not a capture of the packaged application, and it predates the result notice that now stands above the tool result.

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

All reads run under `SET LOCAL ROLE ds_ai_meta` in a read-only repeatable-read transaction that is rolled back, on the assistant's own database session. They read catalog entries only: no rows, statistics or comments. `list_foreign_keys` names only validated keys between approved tables whose key columns `ds_ai_meta` holds `REFERENCES` on. Its count of further keys holds only validated keys to tables of the same schema that both the login and `ds_ai_meta` can see, on columns both hold a privilege on. A key from another schema, or from a table either role cannot see, is neither named nor counted.

`list_tables` returns the names of every table of the schema that `ds_ai_meta` can describe, approved or not. The approved names are already in the first request, so this read exists to add the others. The desktop therefore states it in three places, each in text composed natively: under the table picker before the first request, in the first review, and on the **Allow** card, for example "List every table of schema public that the metadata role can describe, including 1 table you did not approve (at most 256 names). That count is from the list you chose from; a table added since then would also be named." The result review then states how many unapproved names the result actually holds, and the result can still be kept on the device.

## Environment

macOS 27.2.1 (build 26B131) on arm64. Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Python 3.14.6, Chromium 149.0.7827.55 (Playwright), Docker 29.9.2 (linux/arm64). The disposable database was the acceptance script's TLS PostgreSQL 16.16 container (`postgres:16.16`, Debian 16.16-1.pgdg12+1). Checked on 3 December 2026 on branch `claude/awesome-northcutt-c8f616`.

The acceptance script adds three things to its fixture for this task: `REFERENCES (id)` on `public.customers` for `ds_ai_meta`; `public.order_notes`, which references `public.orders` and which `ds_ai_meta` can describe but the turn does not approve; and `public.payments`, which references `public.orders` and which `ds_ai_meta` cannot see. The turn approves `public.orders` and `public.customers`.

## What ran

| Check | Recipient | Result |
| --- | --- | --- |
| Desktop commands, scripted (`scripts/ai_context_acceptance.py`) | Scripted loopback Ollama-format provider, `fixture-tools` | Passed. One turn completed after six reviewed requests of 1,837, 2,123, 2,534, 2,840, 3,010 and 2,542 bytes, each received by the provider byte for byte and in order. Reads: `list_tables public` (100 bytes), `list_foreign_keys public.orders` (195), `describe_table public.customers` (101), then after the follow-up `describe_table public.orders` (226); 622 bytes of results in all. The sixth request offered no tools. The first answer and the follow-up answer were both returned. |
| What the results held, same run | same | The table list named `customers`, `order_notes` and `orders` and not `payments`. The key list named `orders_customer_id_fkey` to `public.customers` and counted one further key, that of `order_notes`, without naming it. The key from `payments`, which `ds_ai_meta` cannot see, was not counted. No request contained `order_notes` before the list was read, and none contained `payments` or the unshared column comment. |
| Activity, same run | Local activity journal | `first_reviewed`, `first_authorized`, `first_dispatched`; three times `tool_requested`, `tool_authorized`, `metadata_reviewed`, `metadata_authorized`, `metadata_dispatched`; `answered`, `followup_reviewed`, `followup_authorized`, `followup_dispatched`; one more five-event read; `completed`. The journal holds no prompt, result or reply text. |
| Table list and its wording, scripted | same | Opening the assistant returned no table list, and a multi-step review before the list was asked for was refused. `ai_context_tables` returned `customers`, `order_notes` and `orders` with the notice that the provider may ask for all 3 names. With `orders` and `customers` approved, the first review and the **Allow** card for `list_tables` said "including 1 table you did not approve", and the result review said "This result names 1 table you did not approve." With all three approved, the first review said every listed table was approved. The sentences are also unit-tested natively for 0, 1 and 254 unapproved tables and for a list longer than 256. |
| Refused scope, scripted | same | A review is refused for an empty table list, a table `ds_ai_meta` cannot see, a repeated table, a qualified name and a missing list. |
| Denied requests, scripted | same | `describe_table public.order_notes` (visible but not approved) and `run_sql` each ended the turn as `denied` with `tool_denied` after one request. A provider that asked for `list_tables` on every reply was denied on the fifth request, which had offered no tools. No read ran for a denied call. |
| Declined, kept, closed, replaced; scripted | same | **Decline** at a tool request ended as `declined`. Stopping at a result review ended as `kept` and the reviewed request could no longer be sent. Closing an answered turn, discarding a reviewed follow-up and replacing an answered turn with a new review each ended as `completed` with the answer kept; the discarded follow-up was not sent. |
| Result changed before sending, scripted | same | `REFERENCES (id)` on `public.customers` was revoked between the review of a `describe_table` result and **Send**. The turn ended as `stale` with no `metadata_dispatched` event, and the provider never received that body. |
| Explorer session, same run | PostgreSQL | The Explorer's backend process and its last query start were unchanged by the turns. Both source tables kept their rows. |
| Provider crate (`cargo test -p datastratum-ai-provider`) | Scripted OpenAI-compatible and Anthropic servers | Passed. The same exchange (tool call, result, answer, follow-up, out-of-scope call) sends its reviewed bytes on both wire formats, and the out-of-scope call is `tool_denied` with delivery `Received`. Unit tests cover the scope enumeration, each denied form, the read and request bounds, the byte budgets and cutting. |
| PostgreSQL reads (`crates/postgres/tests/ai_explore_fixture.py`) | Disposable TLS PostgreSQL 16.16, login `explore_login` with `ds_ai_meta` | Passed. `tables.sql` listed only base tables both roles hold a column privilege on and that `ds_ai_meta` cannot read: not a table with no privileges, one only the login or only `ds_ai_meta` can see, one `ds_ai_meta` can `SELECT`, or a view; nothing for a schema without `USAGE`; 256 of 260 names with 4 counted. `keys.sql` named `b_a_id_fkey` between the approved `a` and `b` and counted 3 further keys (`c`, `pair`, `payroll_2027_layoffs`). It neither named nor counted the keys from the table with no privileges, from `hidden.audit`, from `other.audit` in a schema both roles can use, from the single-role and readable tables, from a table whose key column is not granted, or an unvalidated key. A two-column key kept its column order. A subject that is not approved or not listed, an empty approved set and 65 approved names were refused; 64 were accepted. A revoked privilege changed the next read. Every read ended idle as the login. |
| Browser group `ai-explore` | Compiled renderer, instrumented bridge | Passed on darwin/arm64. No table list is requested until the task is picked; the picker notice; table selection and its limit of eight; the budget; the native wording of each read decision, with 8 and with 0 unapproved tables; the result notice; the follow-up; denied and declined endings; a list that cannot be read; and no overflow at 1440, 1024, 820, 390 and 360 px. The bridge mirrors the native sentences, so this group checks that the panel shows them unchanged, not how they are composed. |
| Desktop commands, real inference | Ollama 0.13.5, `qwen2.5:1.5b`, CPU in Docker | Passed once, with the machine quiet (load average under 5), on commit `d37ab4e`, before the table list became a separate read and before the further-key count was narrowed. It was not repeated afterwards. The model was asked which column links `public.orders` to `public.customers`. It requested `list_foreign_keys public.orders` (195 bytes), answered correctly from the result, and after the follow-up question about the column's type answered without another read. That follow-up answer was wrong: it said `integer`; the column is `bigint`. Three reviewed requests of 1,924, 2,397 and 2,701 bytes were received byte for byte. Activity: the first three events, one five-event read, `answered`, the three follow-up events, `completed`. Reported usage: 3 requests, 1,507 input and 74 output tokens. `list_tables` and `describe_table`, the bounds, and every denied, declined, kept and changed-result case ran scripted only. |

The scripted run sends 36 chat requests in all; the live run sends 6. An earlier live run of the same tree completed the same turn and then failed a check in the acceptance script, which did not expect the `released` receipt that closing the context adds to its last turn. The script was corrected and both runs were repeated.

After the table-list and key-count changes, these ran again on the final tree: formatting, workspace and desktop clippy, workspace tests, desktop tests with `fixtures` (134 passed, 87 ignored), both bindings checks, `pnpm desktop:build`, the scripted acceptance, the PostgreSQL fixture test above, and the browser groups `ai-context`, `ai-draft`, `ai-stream`, `ai-explore`, `ai-providers` and `index-proposal`. The full browser suite and the live model run were last run before those changes.

## Limitations

- Only PostgreSQL 16.16 ran. Other PostgreSQL versions, other engines, Linux and Windows were not run. No installed-package walkthrough was made; the commands ran through Tauri's test runtime and the renderer through the browser bridge.
- OpenAI-compatible and Anthropic formats ran against scripted servers in the provider crate only. No paid endpoint was called. The task is refused for Codex, where it was not exercised.
- A reply with two tool calls is refused rather than answered in part.
- The reviewed bytes say what the provider was given, not that its answer is right. In the live run the small model answered the follow-up from its own guess instead of asking for the column types.
- Once `list_tables` is allowed and its result sent, the provider has the names of every table `ds_ai_meta` can describe in the schema, including tables that were not approved for description. The decision states this and a count. That count comes from the list read when the task was picked, so a table added afterwards is named without being counted there; the result review counts what the result actually holds.
- Tables in another schema cannot be approved, and keys that cross schemas are not reported at all.
- The key order inside a tool result follows the build's JSON map ordering. It is stable within a build and is what the operator reviews; tests compare parsed values.
- A table list is cut at 256 names and to the 4 KiB result limit. A schema with more tables is reported with a count of those not shown.
- The first answer is part of the follow-up request and is shown in its review. Streamed text is on screen before a reply is validated, as described in [the streaming record](ai-reply-stream.md).
- A turn left open for 15 minutes expires. An answered turn that expires is recorded as completed with its answer.

## Review needed before merging

The author did not review this change independently. It adds a disclosure path and database reads, so it needs a reviewer other than its author:

- What a request may contain and what a reply may ask for: `crates/ai-provider/src/explore.rs` (system text, tool definitions, `accept`, `observe`, `follow_up`, the bounds and `fit`).
- The catalog reads and their role and privilege checks: `crates/postgres/src/ai_context/explore.rs`, `tables.sql` and `keys.sql`.
- Scope approval, the wording of each read decision (`every_table`, `detail`, `picker`), the re-read before sending and the turn phases: `apps/desktop/src-tauri/src/ai_context/explore.rs`, the listing command `ai_context_tables` in `ai_context.rs`, the `Request::Explore` paths in `ai_context/exchange.rs`, and `ai_context_review`, `ai_context_followup`, `install` and `ai_context_stop` in `ai_context.rs`.

No credential, vault or statement-execution code was changed. The shared contract gained `AiContextEntry.table`, `AiTableList`, `AiToolRequest.detail`, `AiExplore.listNotice`, `AiTurn.explore`, `AiTask::Explore`, the phases `answered`, `followupReview` and `followupSending`, `AiTool`, `AiToolRequest`, `AiRead`, `AiExplore` and four `MAX_AI_EXPLORE_*` constants; `ai_context_review` takes an optional `tables` argument, and `ai_context_tables` and `ai_context_followup` are new commands. The activity journal accepts four new event names.
