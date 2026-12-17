//! User-configured AI providers. Non-secret settings live in a private JSON file; API keys live in
//! the OS vault (or in memory for this session) and are resolved only by native code. The WebView
//! receives provider references and key status, never key material.
use crate::private_state::private_dir;
use datastratum_ai_provider::{AiProvider, Recipient, Target};
use datastratum_core::{
    AiKeyStatus, AiModelEntry, AiProviderDraft, AiProviderEntry, AiProviderKind,
    AiProviderSettings, AiRecipient, ProfileStorage,
};
use datastratum_credentials::{CredentialRef, CredentialVault, SecretValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use tauri::State;
use uuid::Uuid;

mod codex_location;

type Result<T> = std::result::Result<T, String>;
const FILE: &str = "ai-providers.json";
const MAX_PROVIDERS: usize = 32;
const UNAVAILABLE: &str = "The private AI provider settings are unavailable.";
const UNKNOWN: &str = "This AI provider no longer exists. Refresh the provider list.";
const VAULT: &str =
    "The credential store could not complete this change. The API key was not changed.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    id: Uuid,
    kind: AiProviderKind,
    label: String,
    endpoint: String,
    #[serde(default)]
    model: String,
    /// `native:<uuid>` or `session:<uuid>`. Session references are invalid after restart.
    #[serde(default)]
    credential: Option<String>,
    #[serde(default)]
    revision: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default)]
    local_only: bool,
    #[serde(default)]
    providers: Vec<Stored>,
    /// A Codex executable the operator chose in the native file dialog. It is started only while
    /// it passes the same checks as a detected one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex_executable: Option<String>,
}

/// A configured provider that can receive requests now.
pub(crate) struct Usable {
    pub descriptor: AiRecipient,
    pub recipient: Recipient,
    pub secret: Option<SecretValue>,
}

/// A resolved key and the binding it was resolved under.
type Bound = ([u8; 32], Arc<SecretValue>);

pub(crate) struct AiProviders {
    directory: PathBuf,
    file: Mutex<Option<File>>,
    session: CredentialVault,
    native: Mutex<Option<Arc<CredentialVault>>>,
    /// Resolved keys and their bindings, so admission checks do not reopen the OS vault on every
    /// request.
    cache: Mutex<HashMap<Uuid, Bound>>,
    #[cfg(test)]
    test_native: Option<Arc<CredentialVault>>,
    #[cfg(test)]
    test_codex: Option<PathBuf>,
}

static REGISTRY: OnceLock<Arc<AiProviders>> = OnceLock::new();

/// Install the application registry used by the reviewed AI flows.
pub(crate) fn install(directory: PathBuf) -> Arc<AiProviders> {
    REGISTRY
        .get_or_init(|| Arc::new(AiProviders::new(directory)))
        .clone()
}

/// The global local-only setting and every usable configured provider, in configuration order.
pub(crate) fn usable() -> (bool, Vec<Usable>) {
    match REGISTRY.get() {
        Some(registry) => registry.usable(),
        None => (false, vec![]),
    }
}

/// Binds a key to the provider, type and endpoint it was entered for. The binding is stored in the
/// vault item ahead of the key, so editing the settings file can neither redirect a key to another
/// endpoint nor make another vault item, such as a database password, act as a provider key.
fn binding(stored: &Stored) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"datastratum-ai-provider-key-v1\0");
    digest.update(stored.id.as_bytes());
    digest.update(serde_json::to_vec(&stored.kind).unwrap_or_default());
    digest.update(b"\0");
    digest.update(stored.endpoint.as_bytes());
    digest.finalize().into()
}

/// The key in a vault item, when the item is bound to this provider as currently configured.
fn bound_key(stored: &Stored, item: &SecretValue) -> Option<SecretValue> {
    let (prefix, key) = item.expose().split_at_checked(32)?;
    (!key.is_empty() && prefix == binding(stored)).then(|| SecretValue::new(key.to_vec()))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn needs_key(kind: AiProviderKind, local: bool) -> Option<bool> {
    match kind {
        AiProviderKind::Codex => None,
        AiProviderKind::Ollama if local => None,
        AiProviderKind::Anthropic => Some(true),
        AiProviderKind::OpenAiCompatible => Some(!local),
        AiProviderKind::Ollama => Some(false),
    }
}

fn kind_label(kind: AiProviderKind) -> &'static str {
    match kind {
        AiProviderKind::Ollama => "Ollama",
        AiProviderKind::OpenAiCompatible => "OpenAI-compatible",
        AiProviderKind::Anthropic => "Anthropic",
        AiProviderKind::Codex => "Codex app server (experimental)",
    }
}

fn valid_label(label: &str) -> bool {
    let trimmed = label.trim();
    !trimmed.is_empty()
        && trimmed == label
        && label.chars().count() <= 64
        && !label.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
        })
}

const LISTING_LOCAL_ONLY: &str = "Local providers only is on. Turn it off to list models from a provider that leaves this device.";
/// A loopback OpenAI-compatible endpoint can forward requests, so DataStratum cannot show that they
/// stay on this device.
const FORWARDS: &str = "Local endpoint. DataStratum cannot see where it forwards requests.";
const FORWARDS_LOCAL_ONLY: &str = "Local providers only is on, and DataStratum cannot see where this local endpoint forwards requests, so nothing is sent to it. Add an Ollama server with the Ollama type, or turn off Local providers only to use it.";

/// Why the local-only setting refuses this target.
fn local_only_refusal(target: &Target, other: &'static str) -> &'static str {
    if target.loopback() {
        FORWARDS_LOCAL_ONLY
    } else {
        other
    }
}
const CODEX_NOT_DETECTED: &str = "DataStratum starts only the Codex CLI it finds itself, in a standard installation location or on its PATH, or one you choose with Choose Codex executable. Add the provider with that path.";

/// The canonical file to start, when the endpoint names the Codex executable DataStratum will
/// start.
fn native_codex<'a>(codex: &'a codex_location::Found, endpoint: &str) -> Option<&'a Path> {
    codex
        .executable
        .as_ref()
        .filter(|launch| launch.path.as_os_str() == std::ffi::OsStr::new(endpoint))
        .map(|launch| launch.start.as_path())
}

impl AiProviders {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            file: Mutex::new(None),
            session: CredentialVault::session_only(),
            native: Mutex::new(None),
            cache: Mutex::default(),
            #[cfg(test)]
            test_native: None,
            #[cfg(test)]
            test_codex: None,
        }
    }

    /// The Codex executable DataStratum will start: the operator's choice while it still passes
    /// the checks, otherwise the one found natively. The WebView cannot name it.
    fn codex(&self, file: &File) -> codex_location::Found {
        if let Some(chosen) = &file.codex_executable {
            match codex_location::launchable(Path::new(chosen)) {
                Ok(executable) => {
                    return codex_location::Found {
                        executable: Some(executable),
                        refusal: None,
                    };
                }
                Err(problem) => {
                    let found = self.detected_codex();
                    return codex_location::Found {
                        refusal: Some(problem.message()).or(found.refusal),
                        ..found
                    };
                }
            }
        }
        self.detected_codex()
    }

    fn detected_codex(&self) -> codex_location::Found {
        #[cfg(test)]
        if let Some(path) = &self.test_codex {
            return match codex_location::launchable(path) {
                Ok(executable) => codex_location::Found {
                    executable: Some(executable),
                    refusal: None,
                },
                Err(codex_location::Problem::Absent) => codex_location::Found {
                    executable: None,
                    refusal: None,
                },
                Err(problem) => codex_location::Found {
                    executable: None,
                    refusal: Some(problem.message()),
                },
            };
        }
        codex_location::find(&codex_location::Places::current())
    }

    /// The target a provider is started at. A Codex provider names the executable as found;
    /// it starts the canonical file that was checked, and only if it names the one DataStratum
    /// will start.
    fn target(
        stored: &Stored,
        codex: &codex_location::Found,
    ) -> std::result::Result<Target, &'static str> {
        if stored.kind != AiProviderKind::Codex {
            return Target::new(stored.kind, &stored.endpoint, false)
                .map_err(|_| "The endpoint is invalid.");
        }
        let start = native_codex(codex, &stored.endpoint).ok_or(
            "This is not the Codex CLI DataStratum will start. Edit the provider to use that path.",
        )?;
        start
            .to_str()
            .and_then(|start| Target::new(stored.kind, start, false).ok())
            .ok_or("Codex was not found at this path.")
    }

    fn path(&self) -> PathBuf {
        self.directory.join(FILE)
    }

    fn native(&self) -> Option<Arc<CredentialVault>> {
        #[cfg(test)]
        if let Some(vault) = &self.test_native {
            return Some(vault.clone());
        }
        let mut native = lock(&self.native);
        if native.is_none() {
            *native = CredentialVault::open_accessible_native().map(Arc::new);
        }
        native.clone()
    }

    fn vault(&self, reference: CredentialRef) -> Option<Arc<CredentialVault>> {
        match reference.storage() {
            datastratum_credentials::CredentialStorage::Native => self.native(),
            datastratum_credentials::CredentialStorage::SessionOnly => None,
        }
    }

    fn load(&self) -> Result<MutexGuard<'_, Option<File>>> {
        let mut file = lock(&self.file);
        if file.is_none() {
            let loaded = match std::fs::read(self.path()) {
                Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                    .ok()
                    .filter(|f| f.version == 1 && f.providers.len() <= MAX_PROVIDERS)
                    .ok_or(UNAVAILABLE)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => File {
                    version: 1,
                    ..File::default()
                },
                Err(_) => return Err(UNAVAILABLE.into()),
            };
            *file = Some(loaded);
        }
        Ok(file)
    }

    fn save(&self, file: &File) -> Result<()> {
        private_dir(&self.directory).map_err(|_| UNAVAILABLE)?;
        let bytes = serde_json::to_vec_pretty(file).map_err(|_| UNAVAILABLE)?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| UNAVAILABLE)?;
        temporary
            .write_all(&bytes)
            .and_then(|_| temporary.as_file().sync_all())
            .map_err(|_| UNAVAILABLE)?;
        temporary.persist(self.path()).map_err(|_| UNAVAILABLE)?;
        Ok(())
    }

    fn resolve(&self, stored: &Stored) -> Option<Arc<SecretValue>> {
        let bound = binding(stored);
        if let Some((cached, secret)) = lock(&self.cache).get(&stored.id)
            && *cached == bound
        {
            return Some(secret.clone());
        }
        let reference: CredentialRef = stored.credential.as_deref()?.parse().ok()?;
        let item = match self.vault(reference) {
            Some(vault) => vault.resolve(reference).ok()?,
            None => self.session.resolve(reference).ok()?,
        };
        let secret = Arc::new(bound_key(stored, &item)?);
        lock(&self.cache).insert(stored.id, (bound, secret.clone()));
        Some(secret)
    }

    fn key_status(&self, stored: &Stored, local: bool) -> AiKeyStatus {
        let Some(required) = needs_key(stored.kind, local) else {
            return AiKeyStatus::NotRequired;
        };
        match stored
            .credential
            .as_deref()
            .map(str::parse::<CredentialRef>)
        {
            Some(Ok(reference)) if self.resolve(stored).is_some() => match reference.storage() {
                datastratum_credentials::CredentialStorage::Native => AiKeyStatus::Stored,
                datastratum_credentials::CredentialStorage::SessionOnly => AiKeyStatus::Session,
            },
            _ if required => AiKeyStatus::Missing,
            _ => AiKeyStatus::Optional,
        }
    }

    /// Build the WebView entry and, when available, the native route.
    fn entry(
        &self,
        file: &File,
        codex: &codex_location::Found,
        stored: &Stored,
    ) -> (AiProviderEntry, Option<Usable>) {
        let local_only = file.local_only;
        let target = Self::target(stored, codex);
        let local = target.as_ref().is_ok_and(Target::on_device);
        // A loopback endpoint may run without a key even when it is not known to stay local.
        let key = self.key_status(stored, target.as_ref().is_ok_and(Target::loopback));
        let recipient = target
            .clone()
            .ok()
            .filter(|_| !stored.model.is_empty())
            .and_then(|t| Recipient::with_model(t, &stored.model).ok());
        let status = if let Err(problem) = &target {
            *problem
        } else if stored.model.is_empty() {
            "Choose a model."
        } else if recipient.is_none() {
            "The selected model name is invalid for this endpoint."
        } else if key == AiKeyStatus::Missing {
            "Enter an API key."
        } else if local_only && !local {
            target.as_ref().map_or("", |t| {
                local_only_refusal(t, "Hidden by the local-only setting.")
            })
        } else {
            ""
        };
        let entry = AiProviderEntry {
            id: stored.id.to_string(),
            kind: stored.kind,
            label: stored.label.clone(),
            endpoint: stored.endpoint.clone(),
            model: stored.model.clone(),
            local,
            experimental: stored.kind == AiProviderKind::Codex,
            key,
            available: status.is_empty(),
            status: status.into(),
        };
        let usable = recipient
            .filter(|_| entry.available)
            .map(|recipient| Usable {
                descriptor: AiRecipient {
                    id: entry.id.clone(),
                    label: entry.label.clone(),
                    endpoint: recipient.endpoint().into(),
                    model: recipient.model().into(),
                    local,
                    kind: stored.kind,
                    experimental: recipient.descriptor().capabilities.experimental,
                },
                secret: matches!(key, AiKeyStatus::Stored | AiKeyStatus::Session)
                    .then(|| self.resolve(stored))
                    .flatten()
                    .map(|s| SecretValue::new(s.expose().to_vec())),
                recipient,
            });
        (entry, usable)
    }

    fn settings(&self, file: &File) -> AiProviderSettings {
        let codex = self.codex(file);
        AiProviderSettings {
            local_only: file.local_only,
            providers: file
                .providers
                .iter()
                .map(|p| self.entry(file, &codex, p).0)
                .collect(),
            codex_path: codex.executable.map(|p| p.path.display().to_string()),
            codex_refusal: codex.refusal,
        }
    }

    pub(crate) fn usable(&self) -> (bool, Vec<Usable>) {
        let Ok(file) = self.load() else {
            // Unreadable settings disable every configured provider.
            return (true, vec![]);
        };
        let file = file.as_ref().expect("loaded");
        // Looking for Codex reads file metadata, so it is done once, and only when needed.
        let codex = if file
            .providers
            .iter()
            .any(|p| p.kind == AiProviderKind::Codex)
        {
            self.codex(file)
        } else {
            codex_location::Found {
                executable: None,
                refusal: None,
            }
        };
        (
            file.local_only,
            file.providers
                .iter()
                .filter_map(|p| self.entry(file, &codex, p).1)
                .collect(),
        )
    }

    pub(crate) fn list(&self) -> Result<AiProviderSettings> {
        let file = self.load()?;
        Ok(self.settings(file.as_ref().expect("loaded")))
    }

    fn forget(&self, stored: &mut Stored) -> Result<()> {
        lock(&self.cache).remove(&stored.id);
        let Some(text) = stored.credential.take() else {
            return Ok(());
        };
        let Ok(reference) = text.parse::<CredentialRef>() else {
            return Ok(());
        };
        // Delete only an item bound to this provider. A reference to any other vault item was not
        // written by this registry, so only the reference is dropped.
        let item = match self.vault(reference) {
            Some(vault) => vault.resolve(reference),
            None => self.session.resolve(reference),
        };
        if item.is_ok_and(|item| bound_key(stored, &item).is_none()) {
            return Ok(());
        }
        let removed = match self.vault(reference) {
            Some(vault) => vault.remove(reference),
            None if reference.storage() == datastratum_credentials::CredentialStorage::Native => {
                Err(datastratum_credentials::VaultError::Unavailable)
            }
            None => self.session.remove(reference),
        };
        if removed.is_err() {
            stored.credential = Some(text);
            return Err(VAULT.into());
        }
        Ok(())
    }

    pub(crate) fn save_draft(&self, draft: AiProviderDraft) -> Result<AiProviderSettings> {
        if !valid_label(&draft.label) {
            return Err("Enter a provider name of up to 64 characters.".into());
        }
        let target = Target::new(draft.kind, &draft.endpoint, false).map_err(|_| match draft.kind {
            AiProviderKind::Codex => "Enter the absolute path of the installed Codex executable.",
            _ => "Enter an HTTPS base URL, or an HTTP URL with a literal loopback address such as http://127.0.0.1:1234/v1.",
        })?;
        if !draft.model.is_empty() && Recipient::with_model(target, &draft.model).is_err() {
            return Err("The model name is not valid for this endpoint.".into());
        }
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        if draft.kind == AiProviderKind::Codex
            && native_codex(&self.codex(file), &draft.endpoint).is_none()
        {
            return Err(CODEX_NOT_DETECTED.into());
        }
        let index = match &draft.id {
            Some(id) => {
                let id = Uuid::parse_str(id).map_err(|_| UNKNOWN)?;
                Some(
                    file.providers
                        .iter()
                        .position(|p| p.id == id)
                        .ok_or(UNKNOWN)?,
                )
            }
            None => None,
        };
        let mut changed = file.providers.clone();
        match index {
            Some(i) => {
                let current = &mut changed[i];
                // A key belongs to the endpoint it was entered for. Changing the kind or endpoint
                // deletes it, so a WebView change cannot redirect a stored key elsewhere.
                if current.kind != draft.kind || current.endpoint != draft.endpoint {
                    self.forget(current)?;
                }
                current.kind = draft.kind;
                current.label = draft.label;
                current.endpoint = draft.endpoint;
                current.model = draft.model;
                current.revision += 1;
            }
            None => {
                if changed.len() >= MAX_PROVIDERS {
                    return Err("Remove an unused AI provider before adding another.".into());
                }
                changed.push(Stored {
                    id: Uuid::new_v4(),
                    kind: draft.kind,
                    label: draft.label,
                    endpoint: draft.endpoint,
                    model: draft.model,
                    credential: None,
                    revision: 1,
                });
            }
        }
        let next = File {
            version: 1,
            codex_executable: file.codex_executable.clone(),
            local_only: file.local_only,
            providers: changed,
        };
        self.save(&next)?;
        *file = next;
        Ok(self.settings(file))
    }

    pub(crate) fn remove(&self, id: &str) -> Result<AiProviderSettings> {
        let id = Uuid::parse_str(id).map_err(|_| UNKNOWN)?;
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        let index = file
            .providers
            .iter()
            .position(|p| p.id == id)
            .ok_or(UNKNOWN)?;
        let mut stored = file.providers[index].clone();
        self.forget(&mut stored)?;
        let mut providers = file.providers.clone();
        providers.remove(index);
        let next = File {
            version: 1,
            codex_executable: file.codex_executable.clone(),
            local_only: file.local_only,
            providers,
        };
        self.save(&next)?;
        *file = next;
        Ok(self.settings(file))
    }

    pub(crate) fn remove_key(&self, id: &str) -> Result<AiProviderSettings> {
        let id = Uuid::parse_str(id).map_err(|_| UNKNOWN)?;
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        let index = file
            .providers
            .iter()
            .position(|p| p.id == id)
            .ok_or(UNKNOWN)?;
        let mut providers = file.providers.clone();
        self.forget(&mut providers[index])?;
        providers[index].revision += 1;
        let next = File {
            version: 1,
            codex_executable: file.codex_executable.clone(),
            local_only: file.local_only,
            providers,
        };
        self.save(&next)?;
        *file = next;
        Ok(self.settings(file))
    }

    /// Record the Codex executable the operator chose in the native file dialog, after the same
    /// checks a detected one passes. An npm launcher is recorded as the executable it runs.
    pub(crate) fn choose_codex(&self, chosen: &Path) -> Result<AiProviderSettings> {
        let executable = codex_location::launchable(chosen).map_err(|p| p.message())?;
        let executable = executable
            .path
            .to_str()
            .filter(|p| p.len() <= 1024 && !p.chars().any(char::is_control))
            .ok_or("Choose a Codex executable whose path is plain text of up to 1,024 characters.")?
            .to_owned();
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        let next = File {
            version: 1,
            local_only: file.local_only,
            providers: file.providers.clone(),
            codex_executable: Some(executable),
        };
        self.save(&next)?;
        *file = next;
        Ok(self.settings(file))
    }

    pub(crate) fn set_local_only(&self, enabled: bool) -> Result<AiProviderSettings> {
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        let next = File {
            version: 1,
            codex_executable: file.codex_executable.clone(),
            local_only: enabled,
            providers: file.providers.clone(),
        };
        self.save(&next)?;
        *file = next;
        Ok(self.settings(file))
    }

    /// The native prompt target, whether a key exists, and the kind and endpoint the prompt shows.
    fn key_target(&self, id: &str) -> Result<(Uuid, String, bool, (AiProviderKind, String))> {
        let id = Uuid::parse_str(id).map_err(|_| UNKNOWN)?;
        let guard = self.load()?;
        let file = guard.as_ref().expect("loaded");
        let stored = file.providers.iter().find(|p| p.id == id).ok_or(UNKNOWN)?;
        let target = Target::new(stored.kind, &stored.endpoint, false)
            .map_err(|_| "Correct the provider endpoint before entering a key.")?;
        if needs_key(stored.kind, target.loopback()).is_none() {
            return Err("This provider does not use a DataStratum API key.".into());
        }
        // The ASCII host the connection uses, matching the Endpoint line.
        let host = target.host().unwrap_or_default();
        let text = format!(
            "{} · {}\nProvider type    {}\nEndpoint    {}\nHost    {}\nRequests    {}",
            literal(&stored.label),
            if target.on_device() {
                "This device"
            } else if target.loopback() {
                FORWARDS
            } else {
                "Leaves this device"
            },
            kind_label(stored.kind),
            literal(&target.endpoint()),
            literal(&host),
            "Only after you review each disclosure"
        );
        Ok((
            id,
            text,
            stored.credential.is_some(),
            (stored.kind, stored.endpoint.clone()),
        ))
    }

    fn store_key(
        &self,
        id: Uuid,
        shown: (AiProviderKind, String),
        choice: crate::native_entry::EntryChoice,
    ) -> Result<AiProviderSettings> {
        let secret = choice.secret;
        let text = std::str::from_utf8(secret.expose()).map_err(|_| "The API key must be text.")?;
        if text.is_empty() || text.len() > 8192 || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("The API key must be printable ASCII without spaces.".into());
        }
        let mut guard = self.load()?;
        let file = guard.as_mut().expect("loaded");
        let index = file
            .providers
            .iter()
            .position(|p| p.id == id)
            .ok_or(UNKNOWN)?;
        // The key belongs to the endpoint the native prompt showed. If the provider was moved while
        // the prompt was open, the key is discarded rather than stored for the new endpoint.
        let current = &file.providers[index];
        if (current.kind, &current.endpoint) != (shown.0, &shown.1) {
            return Err("The provider's type or endpoint changed while the key was entered. The key was not saved.".into());
        }
        let mut providers = file.providers.clone();
        // Remove the previous key before recording the new reference.
        self.forget(&mut providers[index])?;
        let mut item = Vec::with_capacity(32 + secret.expose().len());
        item.extend_from_slice(&binding(&providers[index]));
        item.extend_from_slice(secret.expose());
        let item = SecretValue::new(item);
        let reference = match choice.storage {
            ProfileStorage::Native => self
                .native()
                .ok_or(VAULT)?
                .create(&item)
                .map_err(|_| VAULT)?,
            _ => self.session.create(&item).map_err(|_| VAULT)?,
        };
        providers[index].credential = Some(reference.to_string());
        providers[index].revision += 1;
        let next = File {
            version: 1,
            codex_executable: file.codex_executable.clone(),
            local_only: file.local_only,
            providers,
        };
        if let Err(e) = self.save(&next) {
            let _ = match self.vault(reference) {
                Some(vault) => vault.remove(reference),
                None => self.session.remove(reference),
            };
            return Err(e);
        }
        *file = next;
        lock(&self.cache).remove(&id);
        Ok(self.settings(file))
    }

    pub(crate) async fn models(&self, id: &str) -> Result<Vec<AiModelEntry>> {
        let id = Uuid::parse_str(id).map_err(|_| UNKNOWN)?;
        let (target, secret) = {
            let guard = self.load()?;
            let file = guard.as_ref().expect("loaded");
            let stored = file.providers.iter().find(|p| p.id == id).ok_or(UNKNOWN)?;
            let codex = if stored.kind == AiProviderKind::Codex {
                self.codex(file)
            } else {
                codex_location::Found {
                    executable: None,
                    refusal: None,
                }
            };
            let target = Self::target(stored, &codex).map_err(|_| match stored.kind {
                AiProviderKind::Codex => CODEX_NOT_DETECTED,
                _ => "Correct the provider endpoint first.",
            })?;
            // Listing sends the key (or starts Codex), so it leaves the device like a request.
            if file.local_only && !target.on_device() {
                return Err(local_only_refusal(&target, LISTING_LOCAL_ONLY).into());
            }
            let status = self.key_status(stored, target.loopback());
            if status == AiKeyStatus::Missing {
                return Err("Enter an API key before listing models.".into());
            }
            (target, self.resolve(stored))
        };
        let secret = secret
            .as_ref()
            .map(|s| std::str::from_utf8(s.expose()).map_err(|_| VAULT))
            .transpose()?;
        let models = target
            .list_models(secret)
            .await
            .map_err(|e| format!("{e} ({})", e.code()))?;
        Ok(models
            .into_iter()
            .map(|m| AiModelEntry {
                id: m.id,
                display_name: m.display_name,
                default: m.default,
            })
            .collect())
    }
}

/// Escape directional formatting and control characters for the native prompt.
fn literal(value: &str) -> String {
    let mut text = String::new();
    for c in value.chars() {
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
        {
            text.extend(c.escape_unicode());
        } else {
            text.push(c);
        }
    }
    text
}

/// A stable digest of the key, used to detect a changed key between review and dispatch.
pub(crate) fn stamp(secret: &SecretValue) -> [u8; 32] {
    Sha256::digest(secret.expose()).into()
}

type Registry<'a> = State<'a, Arc<AiProviders>>;

async fn blocking<T: Send + 'static>(
    registry: &Arc<AiProviders>,
    work: impl FnOnce(&AiProviders) -> Result<T> + Send + 'static,
) -> Result<T> {
    let registry = registry.clone();
    tauri::async_runtime::spawn_blocking(move || work(&registry))
        .await
        .map_err(|_| UNAVAILABLE.to_owned())?
}

#[tauri::command]
pub(crate) async fn ai_providers_list(registry: Registry<'_>) -> Result<AiProviderSettings> {
    blocking(&registry, |r| r.list()).await
}

#[tauri::command]
pub(crate) async fn ai_provider_save(
    registry: Registry<'_>,
    draft: AiProviderDraft,
) -> Result<AiProviderSettings> {
    blocking(&registry, move |r| r.save_draft(draft)).await
}

#[tauri::command]
pub(crate) async fn ai_provider_remove(
    registry: Registry<'_>,
    id: String,
) -> Result<AiProviderSettings> {
    blocking(&registry, move |r| r.remove(&id)).await
}

#[tauri::command]
pub(crate) async fn ai_provider_key_remove(
    registry: Registry<'_>,
    id: String,
) -> Result<AiProviderSettings> {
    blocking(&registry, move |r| r.remove_key(&id)).await
}

#[tauri::command]
pub(crate) async fn ai_providers_local_only(
    registry: Registry<'_>,
    enabled: bool,
) -> Result<AiProviderSettings> {
    blocking(&registry, move |r| r.set_local_only(enabled)).await
}

/// Open the native credential sheet for a provider's API key. The key goes straight from the
/// native sheet to the vault; the WebView receives only the updated status.
#[tauri::command]
pub(crate) async fn ai_provider_key(
    registry: Registry<'_>,
    window: tauri::WebviewWindow,
    id: String,
) -> Result<AiProviderSettings> {
    let (uuid, target, replacing, shown) = blocking(&registry, move |r| r.key_target(&id)).await?;
    let native_available = blocking(&registry, |r| Ok(r.native().is_some())).await?;
    let context = crate::native_entry::EntryContext {
        saved: true,
        replacing,
        native_available,
    };
    let Some(choice) = crate::native_entry::request_provider_key(&window, target, context).await?
    else {
        return blocking(&registry, |r| r.list()).await;
    };
    blocking(&registry, move |r| r.store_key(uuid, shown, choice)).await
}

/// Let the operator choose the Codex executable in the native file dialog. The WebView only asks
/// for the dialog; the path never comes from it.
#[tauri::command]
pub(crate) async fn ai_provider_codex_choose(
    registry: Registry<'_>,
    window: tauri::WebviewWindow,
) -> Result<AiProviderSettings> {
    crate::workbench_windows::require_window(&window)?;
    match crate::export_picker::choose_codex(window).await? {
        Some(path) => blocking(&registry, move |r| r.choose_codex(&path)).await,
        None => blocking(&registry, |r| r.list()).await,
    }
}

#[tauri::command]
pub(crate) async fn ai_provider_models(
    registry: Registry<'_>,
    id: String,
) -> Result<Vec<AiModelEntry>> {
    registry.models(&id).await
}

#[cfg(test)]
#[path = "ai_providers/tests.rs"]
mod tests;

#[cfg(test)]
impl AiProviders {
    pub(crate) fn with_test_vault(directory: &Path, vault: Option<CredentialVault>) -> Self {
        Self {
            test_native: vault.map(Arc::new),
            test_codex: Some(directory.join(codex_location::EXECUTABLE)),
            ..Self::new(directory.to_owned())
        }
    }

    pub(crate) fn store_test_key(
        &self,
        id: &str,
        key: &str,
        storage: ProfileStorage,
    ) -> Result<AiProviderSettings> {
        let (uuid, _, _, shown) = self.key_target(id)?;
        self.store_key(
            uuid,
            shown,
            crate::native_entry::EntryChoice {
                secret: SecretValue::new(key.as_bytes().to_vec()),
                storage,
            },
        )
    }
}
