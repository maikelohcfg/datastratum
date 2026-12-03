//! Exact request rendering and response decoding for each documented wire format.
//!
//! * Ollama: <https://docs.ollama.com/api/chat>
//! * OpenAI Chat Completions and streaming chunks:
//!   <https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create>
//! * Anthropic Messages and streaming events: <https://platform.claude.com/docs/en/api/messages>,
//!   <https://platform.claude.com/docs/en/build-with-claude/streaming>
use crate::http::{self, Call, too_large};
use crate::provider::{
    Completion, Conversation, Message, Prepared, Session, StopReason, StreamEvent, ToolUse, Usage,
    protocol,
};
use crate::sse::{Decoder, Event};
use crate::transport::{auth, check_local_model};
use crate::{Delivery, ProviderError, ProviderKind, Recipient};
use hyper::Method;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) const ANTHROPIC_VERSION: &str = "2023-06-01";
const MAX_BODY: usize = 64 * 1024;
const OLLAMA_REPLY_LIMIT: usize = 32 * 1024;
const STREAM_LIMIT: usize = 2 * 1024 * 1024;
const TEXT_LIMIT: usize = 64 * 1024;
const ARGUMENT_LIMIT: usize = 16 * 1024;
const MAX_CALLS: usize = 8;
const CHAT_TIMEOUT: Duration = Duration::from_secs(120);

fn invalid() -> ProviderError {
    ProviderError::new(
        "invalid_context",
        "The selected prompt or metadata scope is invalid.",
        Delivery::Unsent,
    )
}
fn over_budget() -> ProviderError {
    ProviderError::new(
        "request_too_large",
        "The complete provider request exceeds its byte budget.",
        Delivery::Unsent,
    )
}
fn incomplete() -> ProviderError {
    ProviderError::new(
        "provider_incomplete",
        "The provider stream ended before the reply was complete.",
        Delivery::Received,
    )
}

fn call_id(call: &ToolUse) -> Result<&str, ProviderError> {
    call.id.as_deref().ok_or_else(invalid)
}

fn arguments(call: &ToolUse) -> Result<Value, ProviderError> {
    serde_json::from_str(call.arguments.get()).map_err(|_| invalid())
}

fn ollama(recipient: &Recipient, c: &Conversation) -> Result<Value, ProviderError> {
    let mut messages = vec![json!({"role":"system","content":c.system})];
    for message in &c.messages {
        messages.push(match message {
            Message::User(text) => json!({"role":"user","content":text}),
            Message::Assistant { text, calls } => {
                let calls = calls
                    .iter()
                    .map(|call| {
                        let mut echoed =
                            json!({"function":{"name":call.name,"arguments":arguments(call)?}});
                        if let Some(id) = &call.id {
                            echoed["id"] = json!(id);
                        }
                        if let Some(index) = call.index {
                            echoed["function"]["index"] = json!(index);
                        }
                        Ok(echoed)
                    })
                    .collect::<Result<Vec<_>, ProviderError>>()?;
                json!({"role":"assistant","content":text,"tool_calls":calls})
            }
            Message::ToolResult { call, content } => {
                let mut result = json!({"role":"tool","tool_name":call.name,"content":content});
                if let Some(id) = &call.id {
                    result["tool_call_id"] = json!(id);
                }
                result
            }
        });
    }
    let mut body = json!({"model":recipient.model(),"messages":messages,"stream":true,
        "options":{"num_predict":c.max_output_tokens,"temperature":0}});
    if !c.tools.is_empty() {
        body["tools"] = json!(
            c.tools
                .iter()
                .map(|t| json!({"type":"function","function":{
            "name":t.name,"description":t.description,"parameters":t.parameters}}))
                .collect::<Vec<_>>()
        );
    }
    Ok(body)
}

fn openai(recipient: &Recipient, c: &Conversation) -> Result<Value, ProviderError> {
    let mut messages = vec![json!({"role":"system","content":c.system})];
    for message in &c.messages {
        messages.push(match message {
            Message::User(text) => json!({"role":"user","content":text}),
            Message::Assistant { text, calls } => {
                let calls = calls
                    .iter()
                    .map(|call| {
                        arguments(call)?;
                        // The arguments string is the validated JSON text, kept verbatim.
                        let text = call.arguments.get();
                        Ok(json!({"id":call_id(call)?,"type":"function","function":{
                        "name":call.name,"arguments":text}}))
                    })
                    .collect::<Result<Vec<_>, ProviderError>>()?;
                let content = (!text.is_empty()).then_some(text);
                if calls.is_empty() {
                    json!({"role":"assistant","content":content})
                } else {
                    json!({"role":"assistant","content":content,"tool_calls":calls})
                }
            }
            Message::ToolResult { call, content } => {
                json!({"role":"tool","tool_call_id":call_id(call)?,"content":content})
            }
        });
    }
    let mut body = json!({"model":recipient.model(),"messages":messages,"stream":true,
        "stream_options":{"include_usage":true},"max_completion_tokens":c.max_output_tokens});
    if !c.tools.is_empty() {
        body["tools"] = json!(
            c.tools
                .iter()
                .map(|t| json!({"type":"function","function":{
            "name":t.name,"description":t.description,"parameters":t.parameters}}))
                .collect::<Vec<_>>()
        );
    }
    Ok(body)
}

fn anthropic(recipient: &Recipient, c: &Conversation) -> Result<Value, ProviderError> {
    let mut messages = vec![];
    for message in &c.messages {
        messages.push(match message {
            Message::User(text) => json!({"role":"user","content":text}),
            Message::Assistant { text, calls } => {
                let mut content = vec![];
                if !text.is_empty() {
                    content.push(json!({"type":"text","text":text}));
                }
                for call in calls {
                    content.push(json!({"type":"tool_use","id":call_id(call)?,"name":call.name,"input":arguments(call)?}));
                }
                json!({"role":"assistant","content":content})
            }
            Message::ToolResult { call, content } => json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":call_id(call)?,"content":content}]}),
        });
    }
    let mut body = json!({"model":recipient.model(),"max_tokens":c.max_output_tokens,
        "system":c.system,"messages":messages,"stream":true});
    if !c.tools.is_empty() {
        body["tools"] = json!(
            c.tools
                .iter()
                .map(|t| json!({"name":t.name,"description":t.description,"input_schema":t.parameters}))
                .collect::<Vec<_>>()
        );
    }
    Ok(body)
}

pub(crate) fn prepare(
    recipient: &Recipient,
    conversation: Conversation,
    session: &Session,
) -> Result<Prepared, ProviderError> {
    if conversation.messages.is_empty()
        || conversation.tools.len() > 16
        || conversation.tools.iter().any(|t| {
            t.name.is_empty()
                || t.name.len() > 64
                || !t
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
    {
        return Err(invalid());
    }
    let body = match recipient.kind() {
        ProviderKind::Ollama => ollama(recipient, &conversation)?.to_string(),
        ProviderKind::OpenAiCompatible => openai(recipient, &conversation)?.to_string(),
        ProviderKind::Anthropic => anthropic(recipient, &conversation)?.to_string(),
        ProviderKind::Codex => crate::codex::render(recipient, &conversation, &session.codex)?,
    };
    if body.len() > MAX_BODY {
        return Err(over_budget());
    }
    Ok(Prepared {
        recipient: recipient.clone(),
        conversation,
        body,
        session: session.clone(),
    })
}

pub(crate) async fn generate<F, Fut>(
    prepared: &Prepared,
    secret: Option<&str>,
    admit: F,
    events: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Completion, ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = bool>,
{
    let recipient = &prepared.recipient;
    let kind = recipient.kind();
    if kind == ProviderKind::Codex {
        if secret.is_some() {
            return Err(http::config_error());
        }
        return crate::codex::generate(prepared, admit, events).await;
    }
    let target = recipient.target().http().ok_or_else(http::config_error)?;
    if kind == ProviderKind::Ollama {
        // The Ollama team bearer is accepted only over verified HTTPS.
        if secret.is_some() && target.url.scheme() != "https" {
            return Err(http::config_error());
        }
        if recipient.is_loopback() {
            check_local_model(recipient, secret).await?;
        }
        let mut lines = OllamaLines::new(recipient);
        http::send(
            target,
            Call {
                method: Method::POST,
                path: recipient.target().chat_path(),
                body: Some(&prepared.body),
                auth: auth(kind, secret),
                headers: &[],
                event_stream: false,
            },
            STREAM_LIMIT,
            CHAT_TIMEOUT,
            async || admit().await,
            &mut |chunk| lines.feed(chunk, events),
        )
        .await?;
        let completion = lines.finish(events)?;
        if !completion.usage.eq(&Usage::default()) {
            events(StreamEvent::Usage(completion.usage));
        }
        return Ok(completion);
    }
    let mut state = Stream::new(kind);
    let mut decoder = Decoder::default();
    let headers: &[(&str, &str)] = if kind == ProviderKind::Anthropic {
        &[("anthropic-version", ANTHROPIC_VERSION)]
    } else {
        &[]
    };
    let rate = {
        let mut sink = |chunk: &[u8]| {
            state.raw(chunk);
            decoder.feed(chunk, &mut |event| state.event(event, events))
        };
        http::send(
            target,
            Call {
                method: Method::POST,
                path: recipient.target().chat_path(),
                body: Some(&prepared.body),
                auth: auth(kind, secret),
                headers,
                event_stream: true,
            },
            STREAM_LIMIT,
            CHAT_TIMEOUT,
            async || admit().await,
            &mut sink,
        )
        .await?
    };
    decoder.finish(&mut |event| state.event(event, events))?;
    let mut completion = state.complete(events)?;
    if !rate.is_empty() {
        events(StreamEvent::RateLimit(rate.clone()));
        completion.rate_limit = Some(rate);
    }
    Ok(completion)
}

#[derive(Deserialize)]
struct OllamaResponse {
    model: String,
    #[serde(default)]
    remote_model: String,
    #[serde(default)]
    remote_host: String,
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
    message: OllamaAssistant,
    #[serde(default)]
    prompt_eval_count: Option<u64>,
    #[serde(default)]
    eval_count: Option<u64>,
}
#[derive(Deserialize)]
struct OllamaAssistant {
    role: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<OllamaCall>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OllamaCall {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: OllamaFunction,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OllamaFunction {
    index: Option<usize>,
    name: String,
    arguments: Box<RawValue>,
}

fn denied_tool() -> ProviderError {
    ProviderError::new(
        "tool_denied",
        "The provider requested a tool or scope outside this grant.",
        Delivery::Received,
    )
}

/// Ollama answers a streaming chat with one JSON object per line. A server that ignores
/// `stream` answers with one object, which is the same format with a single line.
struct OllamaLines<'a> {
    recipient: &'a Recipient,
    pending: Vec<u8>,
    completion: Completion,
    done: bool,
}

impl<'a> OllamaLines<'a> {
    fn new(recipient: &'a Recipient) -> Self {
        Self {
            recipient,
            pending: vec![],
            completion: Completion::new(),
            done: false,
        }
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            self.line(&line, events)?;
        }
        if self.pending.len() > OLLAMA_REPLY_LIMIT {
            return Err(too_large());
        }
        Ok(())
    }

    fn line(
        &mut self,
        line: &[u8],
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        // Nothing may follow the object that ends the reply.
        if self.done {
            return Err(protocol());
        }
        let response: OllamaResponse = serde_json::from_slice(line).map_err(|_| protocol())?;
        if self.recipient.is_loopback()
            && (!response.remote_host.is_empty() || !response.remote_model.is_empty())
        {
            return Err(ProviderError::new(
                "unexpected_remote_model",
                "The local provider reported upstream inference. No further disclosure is authorized.",
                Delivery::Received,
            ));
        }
        if response.message.role != "assistant"
            || response.model != self.recipient.model()
            || self.completion.text.len() + response.message.content.len() > TEXT_LIMIT
        {
            return Err(protocol());
        }
        if !response.message.content.is_empty() {
            self.completion.text.push_str(&response.message.content);
            events(StreamEvent::Text(response.message.content));
        }
        for call in response.message.tool_calls {
            if call.kind.as_deref().is_some_and(|v| v != "function")
                || self.completion.calls.len() >= MAX_CALLS
            {
                return Err(denied_tool());
            }
            self.completion.calls.push(ToolUse {
                id: call.id,
                name: call.function.name,
                arguments: call.function.arguments,
                index: call.function.index,
            });
        }
        if response.done {
            self.done = true;
            self.completion.stop = if response.done_reason.as_deref() == Some("length") {
                StopReason::MaxTokens
            } else {
                StopReason::EndTurn
            };
            self.completion.usage = Usage {
                input_tokens: response.prompt_eval_count,
                output_tokens: response.eval_count,
            };
        }
        Ok(())
    }

    fn finish(
        mut self,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Completion, ProviderError> {
        let rest = std::mem::take(&mut self.pending);
        self.line(&rest, events)?;
        if !self.done {
            return Err(protocol());
        }
        if !self.completion.calls.is_empty() {
            self.completion.stop = StopReason::ToolUse;
        }
        Ok(self.completion)
    }
}

/// Decode a complete Ollama reply: one object, or the lines of a stream.
#[cfg(test)]
pub(crate) fn parse_ollama(
    recipient: &Recipient,
    bytes: &[u8],
) -> Result<Completion, ProviderError> {
    let mut lines = OllamaLines::new(recipient);
    lines.feed(bytes, &mut |_| {})?;
    lines.finish(&mut |_| {})
}

/// Assembles tool calls from fragments keyed by the provider's index.
#[derive(Default)]
struct Pending {
    index: u64,
    id: String,
    name: String,
    arguments: String,
}

struct Stream {
    kind: ProviderKind,
    completion: Completion,
    calls: Vec<Pending>,
    finished: bool,
    events: usize,
    raw: Vec<u8>,
}

impl Stream {
    fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            completion: Completion::new(),
            calls: vec![],
            finished: false,
            events: 0,
            raw: vec![],
        }
    }

    /// Keep a bounded copy of the start of the body for servers that ignore `stream: true`.
    fn raw(&mut self, chunk: &[u8]) {
        if self.events == 0 && self.raw.len() < STREAM_LIMIT {
            self.raw.extend_from_slice(chunk);
        }
    }

    fn text(
        &mut self,
        text: &str,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        if text.is_empty() {
            return Ok(());
        }
        if self.completion.text.len() + text.len() > TEXT_LIMIT {
            return Err(too_large());
        }
        self.completion.text.push_str(text);
        events(StreamEvent::Text(text.to_owned()));
        Ok(())
    }

    fn call(&mut self, index: u64) -> Result<&mut Pending, ProviderError> {
        if let Some(i) = self.calls.iter().position(|c| c.index == index) {
            return Ok(&mut self.calls[i]);
        }
        if self.calls.len() >= MAX_CALLS {
            return Err(denied_tool());
        }
        self.calls.push(Pending {
            index,
            ..Pending::default()
        });
        Ok(self.calls.last_mut().expect("pushed"))
    }

    fn event(
        &mut self,
        event: Event,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        self.events += 1;
        if self.finished && self.kind == ProviderKind::Anthropic {
            return Err(protocol());
        }
        match self.kind {
            ProviderKind::OpenAiCompatible => self.openai(event, events),
            _ => self.anthropic(event, events),
        }
    }

    fn openai(
        &mut self,
        event: Event,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        if event.data == "[DONE]" {
            self.finished = true;
            return Ok(());
        }
        let chunk: OpenAiChunk = serde_json::from_str(&event.data).map_err(|_| protocol())?;
        if let Some(error) = chunk.error {
            return Err(stream_error(
                error.kind.as_deref().or(error.code.as_deref()),
            ));
        }
        if let Some(usage) = chunk.usage {
            self.completion.usage = Usage {
                input_tokens: usage.prompt_tokens,
                output_tokens: usage.completion_tokens,
            };
        }
        for choice in chunk.choices.into_iter().filter(|c| c.index == 0) {
            if let Some(delta) = choice.delta {
                if let Some(text) = delta.content {
                    self.text(&text, events)?;
                }
                for fragment in delta.tool_calls {
                    if fragment.kind.as_deref().is_some_and(|k| k != "function") {
                        return Err(denied_tool());
                    }
                    let pending = self.call(fragment.index)?;
                    if let Some(id) = fragment.id {
                        pending.id.push_str(&id);
                    }
                    if let Some(f) = fragment.function {
                        pending.name.push_str(f.name.as_deref().unwrap_or_default());
                        pending
                            .arguments
                            .push_str(f.arguments.as_deref().unwrap_or_default());
                    }
                    if pending.arguments.len() > ARGUMENT_LIMIT || pending.id.len() > 256 {
                        return Err(too_large());
                    }
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.completion.stop = match reason.as_str() {
                    "stop" => StopReason::EndTurn,
                    "tool_calls" | "function_call" => StopReason::ToolUse,
                    "length" => StopReason::MaxTokens,
                    "content_filter" => StopReason::Refusal,
                    _ => StopReason::Other,
                };
                self.finished = true;
            }
        }
        Ok(())
    }

    fn anthropic(
        &mut self,
        event: Event,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), ProviderError> {
        let value: AnthropicEvent = serde_json::from_str(&event.data).map_err(|_| protocol())?;
        match value {
            AnthropicEvent::MessageStart { message } => {
                self.completion.usage.input_tokens = message.usage.and_then(|u| u.input_tokens);
            }
            AnthropicEvent::ContentBlockStart {
                index,
                content_block,
            } => {
                if let AnthropicBlock::ToolUse { id, name } = content_block {
                    let pending = self.call(index)?;
                    pending.id = id;
                    pending.name = name;
                }
            }
            AnthropicEvent::ContentBlockDelta { index, delta } => match delta {
                AnthropicDelta::TextDelta { text } => self.text(&text, events)?,
                AnthropicDelta::InputJsonDelta { partial_json } => {
                    let pending = self
                        .calls
                        .iter_mut()
                        .find(|c| c.index == index)
                        .ok_or_else(protocol)?;
                    pending.arguments.push_str(&partial_json);
                    if pending.arguments.len() > ARGUMENT_LIMIT {
                        return Err(too_large());
                    }
                }
                AnthropicDelta::Other => {}
            },
            AnthropicEvent::MessageDelta { delta, usage } => {
                if let Some(reason) = delta.stop_reason {
                    self.completion.stop = match reason.as_str() {
                        "end_turn" | "stop_sequence" => StopReason::EndTurn,
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" | "model_context_window_exceeded" => StopReason::MaxTokens,
                        "refusal" => StopReason::Refusal,
                        _ => StopReason::Other,
                    };
                }
                if let Some(output) = usage.and_then(|u| u.output_tokens) {
                    self.completion.usage.output_tokens = Some(output);
                }
            }
            AnthropicEvent::MessageStop => self.finished = true,
            AnthropicEvent::Error { error } => return Err(stream_error(Some(&error.kind))),
            AnthropicEvent::ContentBlockStop { .. }
            | AnthropicEvent::Ping
            | AnthropicEvent::Other => {}
        }
        Ok(())
    }

    fn complete(
        mut self,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Completion, ProviderError> {
        if self.events == 0 && self.kind == ProviderKind::OpenAiCompatible {
            return self.unstreamed(events);
        }
        if !self.finished {
            return Err(incomplete());
        }
        for pending in std::mem::take(&mut self.calls) {
            let arguments = if pending.arguments.trim().is_empty() {
                "{}".to_owned()
            } else {
                pending.arguments
            };
            let arguments = RawValue::from_string(arguments).map_err(|_| denied_tool())?;
            if pending.name.is_empty() || pending.id.is_empty() {
                return Err(protocol());
            }
            let call = ToolUse {
                id: Some(pending.id),
                name: pending.name,
                arguments,
                index: None,
            };
            events(StreamEvent::ToolCall(call.clone()));
            self.completion.calls.push(call);
        }
        if !self.completion.calls.is_empty() {
            self.completion.stop = StopReason::ToolUse;
        }
        let usage = self.completion.usage;
        if usage != Usage::default() {
            events(StreamEvent::Usage(usage));
        }
        Ok(self.completion)
    }

    /// Some compatible servers ignore `stream` and answer with one `chat.completion` object.
    fn unstreamed(
        self,
        events: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Completion, ProviderError> {
        let response: OpenAiCompletion =
            serde_json::from_slice(&self.raw).map_err(|_| protocol())?;
        let mut stream = Stream::new(ProviderKind::OpenAiCompatible);
        stream.events = 1;
        let choice = response
            .choices
            .into_iter()
            .find(|c| c.index == 0)
            .ok_or_else(protocol)?;
        if let Some(text) = choice.message.content {
            stream.text(&text, events)?;
        }
        for (i, call) in choice.message.tool_calls.into_iter().enumerate() {
            if call.kind != "function" {
                return Err(denied_tool());
            }
            let pending = stream.call(i as u64)?;
            pending.id = call.id;
            pending.name = call.function.name;
            pending.arguments = call.function.arguments;
        }
        stream.completion.usage = response
            .usage
            .map(|u| Usage {
                input_tokens: u.prompt_tokens,
                output_tokens: u.completion_tokens,
            })
            .unwrap_or_default();
        stream.finished = choice.finish_reason.is_some();
        stream.complete(events)
    }
}

fn stream_error(kind: Option<&str>) -> ProviderError {
    let (code, message) = kind.and_then(http::classify).unwrap_or((
        "provider_error",
        "The provider reported an error while streaming the reply.",
    ));
    ProviderError::new(code, message, Delivery::Received)
}

#[derive(Deserialize)]
struct OpenAiChunk {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
    #[serde(default)]
    error: Option<OpenAiStreamError>,
}
#[derive(Deserialize)]
struct OpenAiStreamError {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    code: Option<String>,
}
#[derive(Deserialize)]
struct OpenAiChoice {
    #[serde(default)]
    index: u64,
    #[serde(default)]
    delta: Option<OpenAiDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct OpenAiDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAiFragment>,
}
#[derive(Deserialize)]
struct OpenAiFragment {
    index: u64,
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    function: Option<OpenAiFunctionFragment>,
}
#[derive(Deserialize)]
struct OpenAiFunctionFragment {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}
#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct OpenAiCompletion {
    choices: Vec<OpenAiFullChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}
#[derive(Deserialize)]
struct OpenAiFullChoice {
    #[serde(default)]
    index: u64,
    message: OpenAiMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct OpenAiMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAiFullCall>,
}
#[derive(Deserialize)]
struct OpenAiFullCall {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: OpenAiFullFunction,
}
#[derive(Deserialize)]
struct OpenAiFullFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicEvent {
    MessageStart {
        message: AnthropicMessage,
    },
    ContentBlockStart {
        index: u64,
        content_block: AnthropicBlock,
    },
    ContentBlockDelta {
        index: u64,
        delta: AnthropicDelta,
    },
    ContentBlockStop {
        #[allow(dead_code)]
        index: u64,
    },
    MessageDelta {
        delta: AnthropicStop,
        #[serde(default)]
        usage: Option<AnthropicUsage>,
    },
    MessageStop,
    Ping,
    Error {
        error: AnthropicError,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct AnthropicMessage {
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}
#[derive(Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicBlock {
    ToolUse {
        id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicDelta {
    TextDelta {
        text: String,
    },
    InputJsonDelta {
        partial_json: String,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct AnthropicStop {
    #[serde(default)]
    stop_reason: Option<String>,
}
#[derive(Deserialize)]
struct AnthropicError {
    #[serde(rename = "type")]
    kind: String,
}
