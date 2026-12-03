use datastratum_ai_provider::Recipient;
use datastratum_core::AiRecipient;
use datastratum_credentials::SecretValue;

use super::Result;

pub(super) struct Route {
    pub descriptor: AiRecipient,
    pub recipient: Recipient,
    // Only the native adapter can consume the configured bearer or API key.
    bearer: Option<SecretValue>,
}

impl Route {
    pub fn bearer(&self) -> Option<&str> {
        self.bearer.as_ref().map(|value| {
            std::str::from_utf8(value.expose()).expect("provider authentication was read as UTF-8")
        })
    }
    pub fn stamp(&self) -> Option<[u8; 32]> {
        self.bearer.as_ref().map(crate::ai_providers::stamp)
    }
}

fn setting(key: &str) -> Result<Option<String>> {
    match std::env::var(key) {
        Ok(v) if v.trim().is_empty() => Err("A native AI provider setting is empty.".into()),
        Ok(v) => Ok(Some(v)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err("A native AI provider setting is invalid.".into()),
    }
}

fn route(
    id: &str,
    label: &str,
    endpoint: String,
    model: String,
    local: bool,
    bearer: Option<String>,
) -> Result<Route> {
    let bearer = bearer.map(|s| SecretValue::new(s.into_bytes()));
    if !local && !endpoint.starts_with("https://") {
        return Err("The remote AI provider requires HTTPS.".into());
    }
    let recipient = Recipient::new(&endpoint, &model, local).map_err(|e| e.to_string())?;
    let descriptor = AiRecipient {
        id: id.into(),
        label: label.into(),
        endpoint: recipient.endpoint().into(),
        model: recipient.model().into(),
        local,
        kind: datastratum_core::AiProviderKind::Ollama,
        experimental: false,
    };
    Ok(Route {
        descriptor,
        recipient,
        bearer,
    })
}

pub(super) fn configured() -> Result<Vec<Route>> {
    let local = route(
        "local",
        "Local Ollama",
        setting("DATASTRATUM_AI_LOCAL_ENDPOINT")?
            .unwrap_or_else(|| "http://127.0.0.1:11434".into()),
        setting("DATASTRATUM_AI_LOCAL_MODEL")?.unwrap_or_else(|| "qwen2.5:1.5b".into()),
        true,
        None,
    )?;
    let mut routes = vec![local];
    // An invalid optional remote recipient cannot receive disclosures. Local-only
    // work remains available even when its remote configuration is incomplete.
    if let Ok(Some(remote)) = remote() {
        routes.push(remote);
    }
    // Providers configured in the desktop settings. Each carries its natively resolved key.
    let (local_only, providers) = crate::ai_providers::usable();
    routes.extend(providers.into_iter().map(|p| Route {
        descriptor: p.descriptor,
        recipient: p.recipient,
        bearer: p.secret,
    }));
    // The local-only setting hides every recipient that would send data off this device.
    if local_only {
        routes.retain(|r| r.descriptor.local);
    }
    Ok(routes)
}

fn remote() -> Result<Option<Route>> {
    let (Some(endpoint), Some(model)) = (
        setting("DATASTRATUM_AI_REMOTE_ENDPOINT")?,
        setting("DATASTRATUM_AI_REMOTE_MODEL")?,
    ) else {
        return Ok(None);
    };
    route(
        "remote",
        "Remote Ollama",
        endpoint,
        model,
        false,
        setting("DATASTRATUM_AI_REMOTE_BEARER")?,
    )
    .map(Some)
}
