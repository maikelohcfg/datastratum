//! Model discovery from each provider's own listing endpoint. Requests carry only authentication.
use crate::http::{self, Call};
use crate::provider::{ModelDescriptor, protocol};
use crate::transport::{Http, auth};
use crate::wire::ANTHROPIC_VERSION;
use crate::{Delivery, ProviderError, ProviderKind, Target};
use hyper::Method;
use serde::Deserialize;
use std::time::Duration;

const LIST_LIMIT: usize = 4 * 1024 * 1024;
const MAX_MODELS: usize = 2000;
const LIST_TIMEOUT: Duration = Duration::from_secs(20);

async fn get(
    target: &Http,
    path: String,
    secret: Option<&str>,
    headers: &[(&'static str, &'static str)],
) -> Result<Vec<u8>, ProviderError> {
    let mut bytes = Vec::new();
    http::send(
        target,
        Call {
            method: Method::GET,
            path,
            body: None,
            auth: auth(target.kind, secret),
            headers,
            event_stream: false,
        },
        LIST_LIMIT,
        LIST_TIMEOUT,
        async || true,
        &mut |chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        },
    )
    .await
    // A listing carries no reviewed content, so its delivery state is irrelevant.
    .map_err(|e| e.with_delivery(Delivery::Unsent))?;
    Ok(bytes)
}

#[derive(Deserialize)]
struct OllamaTags {
    models: Vec<OllamaTag>,
}
#[derive(Deserialize)]
struct OllamaTag {
    name: String,
    #[serde(default)]
    remote_host: Option<String>,
    #[serde(default)]
    remote_model: Option<String>,
}
#[derive(Deserialize)]
struct OpenAiList {
    data: Vec<OpenAiModel>,
}
#[derive(Deserialize)]
struct OpenAiModel {
    id: String,
}
#[derive(Deserialize)]
struct AnthropicList {
    data: Vec<AnthropicModel>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    last_id: Option<String>,
}
#[derive(Deserialize)]
struct AnthropicModel {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

fn named(id: String, display_name: Option<String>) -> ModelDescriptor {
    ModelDescriptor {
        id,
        display_name,
        default: false,
    }
}

pub(crate) async fn list(
    target: &Target,
    secret: Option<&str>,
) -> Result<Vec<ModelDescriptor>, ProviderError> {
    let mut models = match (target.kind, target.http(), target.binary()) {
        (ProviderKind::Codex, _, Some(binary)) => {
            if secret.is_some() {
                return Err(http::config_error());
            }
            crate::codex::list_models(binary).await?
        }
        (ProviderKind::Ollama, Some(h), _) => {
            if secret.is_some() && h.url.scheme() != "https" {
                return Err(http::config_error());
            }
            let tags: OllamaTags =
                serde_json::from_slice(&get(h, "/api/tags".into(), secret, &[]).await?)
                    .map_err(|_| protocol())?;
            tags.models
                .into_iter()
                // A loopback endpoint must not offer models that run upstream.
                .filter(|m| {
                    h.loopback.is_none()
                        || (m.remote_host.as_deref().unwrap_or_default().is_empty()
                            && m.remote_model.as_deref().unwrap_or_default().is_empty())
                })
                .map(|m| named(m.name, None))
                .collect()
        }
        (ProviderKind::OpenAiCompatible, Some(h), _) => {
            let list: OpenAiList =
                serde_json::from_slice(&get(h, format!("{}/models", h.base), secret, &[]).await?)
                    .map_err(|_| protocol())?;
            list.data.into_iter().map(|m| named(m.id, None)).collect()
        }
        (ProviderKind::Anthropic, Some(h), _) => {
            let mut models = vec![];
            let mut after: Option<String> = None;
            for _ in 0..8 {
                let mut path = "/v1/models?limit=1000".to_owned();
                if let Some(id) = &after {
                    if !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    {
                        return Err(protocol());
                    }
                    path.push_str("&after_id=");
                    path.push_str(id);
                }
                let page: AnthropicList = serde_json::from_slice(
                    &get(h, path, secret, &[("anthropic-version", ANTHROPIC_VERSION)]).await?,
                )
                .map_err(|_| protocol())?;
                models.extend(page.data.into_iter().map(|m| named(m.id, m.display_name)));
                if !page.has_more || page.last_id.is_none() || models.len() >= MAX_MODELS {
                    break;
                }
                after = page.last_id;
            }
            models
        }
        _ => return Err(http::config_error()),
    };
    models.retain(|m| {
        !m.id.is_empty()
            && m.id.len() <= 128
            && m.id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:_/-@+".contains(&b))
    });
    models.truncate(MAX_MODELS);
    for m in &mut models {
        m.display_name = m.display_name.take().and_then(displayable);
    }
    Ok(models)
}

/// A provider-supplied display name without control, line-separator, zero-width or bidirectional
/// formatting characters, so it cannot reorder or hide text where it is shown.
fn displayable(name: String) -> Option<String> {
    let text: String = name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
        })
        .collect();
    let text = text.trim();
    (!text.is_empty() && text.len() <= 128).then(|| text.to_owned())
}

impl Target {
    /// List models offered by this endpoint. Only authentication is sent.
    pub async fn list_models(
        &self,
        credential: Option<&str>,
    ) -> Result<Vec<ModelDescriptor>, ProviderError> {
        list(self, credential).await
    }
}

#[cfg(test)]
mod tests {
    use super::displayable;

    #[test]
    fn display_names_lose_bidirectional_and_control_characters() {
        assert_eq!(
            displayable("GPT \u{202e}lmth.exe\u{202c} mini\u{200b}\n".into()).as_deref(),
            Some("GPT lmth.exe mini")
        );
        assert_eq!(displayable("\u{2066}\u{2069}\t".into()), None);
        assert_eq!(displayable("x".repeat(129)), None);
        assert_eq!(
            displayable("Claude Fixture 4".into()).as_deref(),
            Some("Claude Fixture 4")
        );
    }
}
