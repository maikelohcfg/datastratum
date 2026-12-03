# Streamed assistant replies and provider reports

While a reviewed request is in flight, the assistant shows the reply text as it arrives under **Received so far · not yet checked**. The native turn emits that text on the event `ai-context-stream` to the window that sent the request, and only while the turn is still waiting for that request. The complete reply is validated as before; the settled turn replaces whatever was streamed. A turn also reports what the provider stated: token counts, rate limits where the adapter gives them, and the HTTP status and `retry-after` of a failed request. [Turn commands](../../apps/desktop/src-tauri/src/ai_context.rs) · [Send path](../../apps/desktop/src-tauri/src/ai_context/exchange.rs) · [Ollama stream parser](../../crates/ai-provider/src/wire.rs) · [Renderer](../../apps/desktop/src/ai-context-workspace.tsx) · [Desktop guide](../../apps/desktop/README.md#review-an-ai-request-about-a-postgresql-table)

## What changed for the operator

- The Ollama adapter now sends `"stream":true` and reads one JSON object per line. This is part of the reviewed body, so an Ollama request is one byte shorter than before (`true` for `false`). The OpenAI-compatible, Anthropic and Codex adapters already streamed.
- Streamed text is on screen before the complete reply has been checked. Until the turn settles the panel labels it **Received so far · not yet checked** and says the complete reply may still be refused. It is bounded by the 8,192-byte reply limit, past which the provider layer refuses the reply.
- **Stop waiting** keeps its meaning: before dispatch the turn is withheld, after dispatch delivery is unconfirmed. The partial text is discarded and is in neither the returned turn nor the activity journal.
- The provider report holds numbers, a reset time of at most 64 characters from a fixed character set, and a fixed DataStratum error code. Provider error text is never kept.

## Environment

macOS 27.2.1 (build 26B131) on arm64. Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Python 3.14.6, Chromium 149.0.7827.55 (Playwright), Docker 29.9.2 (linux/arm64). The disposable database was the acceptance script's TLS PostgreSQL 16.16 container. Checked on 3 December 2026 on branch `claude/awesome-northcutt-c8f616`, commit `0e3e26e` and the tree that follows it.

## What ran

| Check | Recipient | Result |
| --- | --- | --- |
| Desktop commands, scripted (`scripts/ai_context_acceptance.py`) | Scripted loopback Ollama-format provider, `fixture-tools` | Passed. A draft reply sent in three lines reached the window as three fragments with contiguous offsets whose concatenation equals the settled reply; nothing was emitted for the request that returned a tool call. The turn reported `{"requests":1,"inputTokens":212,"outputTokens":31}`. The explain turn's reviewed and received bodies matched at 1,197 and 1,196 bytes. |
| Stop mid-stream, scripted | same | The provider sent `Partial ` and stalled. The fragment reached the window, **Stop** returned `uncertain`, the in-flight send settled as `uncertain`, and neither receipt contains the partial text. |
| Refused request, scripted | same | HTTP 429 with `Retry-After: 7` and an error body naming a key ended the turn as `unavailable` with `failure` `{"code":"rate_limited","status":429,"retryAfterSeconds":7}`. The key text is absent from the returned turn. |
| Ollama stream parser (`ollama_streams_text_lines_a_tool_call_and_usage`) | Scripted TCP server | Text split across chunk boundaries, a tool call in its own line, usage from the final line, and one unterminated object as sent by a non-streaming server all parse. A stream that ends early, sends data after its final line or exceeds its bounds is `provider_protocol` with delivery `Received`. |
| Browser group `ai-stream` | Compiled renderer, instrumented bridge | Passed on darwin/arm64. Ordered text appears in flight; a fragment for another turn and an out-of-order fragment are ignored; no overflow at 1440, 820, 390 and 360 px once the workbench has laid out its panes after each resize; the settled reply replaces the text and shows tokens and rate limits; stopping mid-stream shows **Delivery unconfirmed** with no partial text; text streamed before a tool request is gone at the tool prompt; a refused request shows `HTTP 429 · retry after 7 s · rate_limited`. |
| Desktop commands, real inference | Ollama 0.13.5, `qwen2.5:1.5b`, CPU in Docker | Passed once, with the machine quiet. The explain answer went through the real adapter's line stream and reached the window as 93 fragments with contiguous offsets whose concatenation equals the settled reply. The turn reported `{"requests":2,"inputTokens":494,"outputTokens":129}` and no rate limit. Reviewed and received bodies matched at 1,196 and 1,257 bytes. The draft turn completed on its first request. Stopping mid-stream and the refused request ran scripted only. The multi-step turn of the same run is in [its own record](ai-multi-step-turn.md#what-ran). |

Rate-limit reporting through the desktop commands ran only for the failure case above. Remaining-request and remaining-token headers are covered by the provider crate's scripted OpenAI and Anthropic tests and by the browser group; no desktop-command run had a provider that sends them.

## Limitations

- Streamed text is shown before validation. A reply that is later refused, for example one that ends in a denied tool call or exceeds a bound, may have been partly visible.
- The event goes to the window that invoked the send, by label. The renderer also ignores events for another turn, an earlier request or a non-contiguous offset.
- Token counts are the provider's own. Ollama reports no rate limits. Codex reports a percentage of its plan window; that path was not exercised here.
- The acceptance script's observer in front of the real Ollama server reads the whole reply before passing it on. The 93 fragments of the live run were therefore parsed from one delivery; text arriving over time from a real model was not observed through the desktop commands. Timing was exercised with the scripted provider, which stalls after its first line.
- The browser group first measured the panel immediately after a viewport resize and failed about one run in two at 360 px: the workbench sizes its panes shortly after the resize, and the panel was briefly 119 px wide. The check now waits for that layout. At the settled width there was no overflow in eight consecutive runs.
- Linux and Windows were not run. No installed-package walkthrough was made.

## Review needed before merging

The author did not review this change independently.

- The Ollama request body and its reply parser: `crates/ai-provider/src/wire.rs` (`OllamaLines`, `"stream":true`).
- What may be emitted to the WebView and when: the `stream` closure in `apps/desktop/src-tauri/src/ai_context/exchange.rs` and the emit in `ai_context_send`.
- What a failure keeps: `AiFailure` and `TurnState::absorb` in `apps/desktop/src-tauri/src/ai_context.rs`.

No credential, vault, connection or execution code was changed. The shared contract gained `AiTurn.usage`, `AiTurn.rateLimit`, `AiTurn.failure`, `AiUsage`, `AiRateLimit`, `AiFailure`, `AiStreamEvent`, `AI_STREAM_EVENT` and `MAX_AI_REPLY_BYTES`.
