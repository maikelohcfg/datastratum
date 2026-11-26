use datastratum_core::{ProfileEnvironment, ProfileFields, ProfileStorage};
use datastratum_credentials::{CredentialVault, SecretValue};
use tokio::sync::oneshot;

#[cfg(target_os = "linux")]
#[path = "native_entry/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "native_entry/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "native_entry/windows.rs"]
mod platform;

#[derive(Clone, Copy)]
pub struct EntryContext {
    pub saved: bool,
    pub replacing: bool,
    pub native_available: bool,
}

pub struct EntryChoice {
    pub secret: SecretValue,
    pub storage: ProfileStorage,
}

type ResultChoice = Result<Option<EntryChoice>, String>;
type Reply = oneshot::Sender<ResultChoice>;
const OPEN_ERROR: &str = "The native credential window could not be opened.";

struct Prompt {
    target: String,
    context: EntryContext,
    initial_session: bool,
}

impl Prompt {
    fn new(fields: &ProfileFields, context: EntryContext) -> Self {
        // Native labels render plain text. Escape directional formatting in user-supplied
        // identifiers so it cannot change the visual order of trusted field labels.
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
        fn endpoint(host: &str, port: u16) -> String {
            let host = literal(host);
            if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            }
        }
        let environment = match fields.environment {
            ProfileEnvironment::Development => "Development",
            ProfileEnvironment::Staging => "Staging",
            ProfileEnvironment::Production => "Production",
        };
        let route = fields.ssh.as_ref().map_or_else(
            || "Direct · verified TLS".into(),
            |ssh| {
                format!(
                    "SSH via {}@{} · verified database TLS",
                    literal(&ssh.username),
                    endpoint(&ssh.host, ssh.port)
                )
            },
        );
        let target = if let Some(mongo) = &fields.mongo {
            let trust = mongo.ca.as_ref().map_or_else(
                || "Default trusted roots".into(),
                |ca| format!("{}\nSHA-256    {}", literal(&ca.name), literal(&ca.sha256)),
            );
            format!(
                "MongoDB · {} · {environment}\nDatabase user    {}\nDatabase    {}\nAuthentication database    {}\nHost and port    {}\nRoute    {route}\nCertificate authority    {trust}",
                literal(&fields.name),
                literal(&fields.username),
                literal(&fields.database),
                literal(fields.authentication_database()),
                endpoint(&fields.host, fields.port)
            )
        } else {
            format!(
                "PostgreSQL · {} · {environment}\nDatabase role    {}\nDatabase    {}\nHost and port    {}\nRoute    {route}",
                literal(&fields.name),
                literal(&fields.username),
                literal(&fields.database),
                endpoint(&fields.host, fields.port)
            )
        };
        Self {
            target,
            context,
            initial_session: context.native_available && fields.storage == ProfileStorage::Session,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl EntryContext {
    fn title(self, session: bool, confirming: bool) -> &'static str {
        if confirming {
            "Replace this credential?"
        } else if self.replacing && !session {
            "Replace saved credential"
        } else if self.replacing {
            "Use a session credential"
        } else if self.saved {
            "Save database credential"
        } else {
            "Enter database credential"
        }
    }

    fn primary(self, session: bool, confirming: bool) -> &'static str {
        if confirming && self.saved {
            "Replace credential"
        } else if confirming {
            "Use replacement"
        } else if session {
            "Use for this session"
        } else if self.replacing {
            "Review replacement"
        } else if self.saved {
            "Save credential"
        } else {
            "Use credential"
        }
    }

    fn effect(self) -> &'static str {
        if self.saved {
            "Replace the saved credential now. Affected sessions will need to reconnect. Credential-linked grants will need authorization again."
        } else {
            "Replace when you save this profile. After the profile is saved, affected sessions will need to reconnect. Credential-linked grants will need authorization again."
        }
    }
}

fn storage_available() -> bool {
    CredentialVault::open_accessible_native().is_some()
}

pub async fn request(
    window: &tauri::WebviewWindow,
    target: &ProfileFields,
    context: EntryContext,
) -> ResultChoice {
    let prompt = Prompt::new(target, context);
    let parent = window.clone();
    let (reply, result) = oneshot::channel();
    window
        .run_on_main_thread(move || platform::show(&parent, prompt, reply))
        .map_err(|_| OPEN_ERROR.to_owned())?;
    result
        .await
        .map_err(|_| "Native credential entry closed before returning a result.".to_owned())?
}
