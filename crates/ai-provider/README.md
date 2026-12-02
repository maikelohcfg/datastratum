# Ollama disclosure adapter

The first request contains the prompt, selected PostgreSQL identifiers and the schema of the single `describe_object` tool. The follow-up contains that history, the validated assistant tool call, and a role-bound tool result. A provider call ID, when present, is preserved in both messages. The byte count shown for review covers the full UTF-8 request body, including JSON escaping. Authentication is a native bearer header over HTTPS. [Ollama chat API](https://docs.ollama.com/api/chat) · [Ollama tool calling](https://docs.ollama.com/capabilities/tool-calling)

A loopback model capability check sends only the configured model name to `/api/show`. The adapter requires a local model description and the tools capability and rejects cloud-backed models. It connects directly to the configured address, ignores HTTP proxy settings and never follows redirects or retries. A local endpoint must be a trusted local service. Operators can also disable server-side cloud features with `OLLAMA_NO_CLOUD=1`. A team endpoint requires HTTPS and platform certificate verification. [Ollama local and cloud routing](https://docs.ollama.com/cloud)

`dispatch_checked` invokes the native admission check after establishing the chat connection and immediately before sending the reviewed bytes. Dropping the future closes its socket. Once writing begins, a disconnect leaves delivery unconfirmed. The adapter performs one request per consent. The native host owns grants, timing, cancellation and redacted audit events.

## Verification

The wire tests use disposable TCP listeners to compare the entire body against its reviewed string, reject remote aliases, refuse redirects, stop a stale dispatch and preserve delivery uncertainty. Run them with `cargo test --locked -p datastratum-ai-provider`.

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
