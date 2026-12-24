use datastratum_core::{KeyProfileEngine, ProfileEnvironment, ProfileFields, ProfileStorage};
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
    /// The secret is an AI provider API key rather than a database password.
    api_key: bool,
}

/// Wording for an AI provider key. The prompt, storage choices and handling are unchanged.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn word(api_key: bool, text: &'static str) -> &'static str {
    if !api_key {
        return text;
    }
    match text {
        "Save database credential" => "Save AI provider key",
        "Enter database credential" => "Enter AI provider key",
        "Replace saved credential" => "Replace saved API key",
        "Use a session credential" => "Use a session API key",
        "Replace this credential?" => "Replace this API key?",
        "Database password" => "API key",
        "New database password" => "New API key",
        "Database target" => "AI provider",
        "Stored in your desktop keyring when you save this profile."
        | "Stored in Credential Manager when you save this profile." => {
            "Stored on this device when you save the key."
        }
        t if t.starts_with("Replace the saved credential now.")
            || t.starts_with("Replace when you save this profile.") =>
        {
            "Replace the saved API key now. Turns already reviewed for this provider will need review again."
        }
        t => t,
    }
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
        let route = match (&fields.ssh, fields.uses_tls()) {
            (None, true) => "Direct · verified TLS".into(),
            (None, false) if fields.sqlserver.is_some() => "Direct · plain text requested".into(),
            (None, false) => "Direct · unencrypted TCP".into(),
            (Some(ssh), tls) => format!(
                "SSH via {}@{} · {}",
                literal(&ssh.username),
                endpoint(&ssh.host, ssh.port),
                if tls {
                    "verified database TLS"
                } else if fields.sqlserver.is_some() {
                    "plain text requested after the bastion"
                } else {
                    "no database TLS after the bastion"
                }
            ),
        };
        let database = fields.initial_database();
        let database = if database.is_empty() {
            "No default database"
        } else {
            database
        };
        let trust = |default: &str| {
            if !fields.uses_tls() {
                return if fields.sqlserver.is_some() {
                    "Default trusted roots if SQL Server requires TLS"
                } else {
                    "Database TLS is disabled"
                }
                .into();
            }
            fields.ca().map_or_else(
                || default.to_owned(),
                |ca| format!("{}\nSHA-256    {}", literal(&ca.name), literal(&ca.sha256)),
            )
        };
        let target = if let Some(mysql) = &fields.mysql {
            format!(
                "{} · {} · {environment}\nDatabase user    {}\nTarget database    {}\nHost and port    {}\nRoute    {route}\nTLS trust    {}",
                mysql.engine.label(),
                literal(&fields.name),
                literal(&fields.username),
                literal(database),
                endpoint(&fields.host, fields.port),
                trust("Public certificate authorities"),
            )
        } else if fields.sqlserver.is_some() {
            format!(
                "SQL Server · {} · {environment}\nSQL login    {}\nTarget database    {}\nHost and port    {}\nRoute    {route}\nCertificate authority    {}",
                literal(&fields.name),
                literal(&fields.username),
                literal(database),
                endpoint(&fields.host, fields.port),
                trust("Default trusted roots"),
            )
        } else if let Some(key) = &fields.key {
            let engine = match key.engine {
                KeyProfileEngine::Redis => "Redis",
                KeyProfileEngine::Valkey => "Valkey",
            };
            format!(
                "{engine} · {} · {environment}\nACL user    {}\nHost and port    {}\nLogical database    DB {}\nRoute    {route}\nTLS trust    {}",
                literal(&fields.name),
                literal(&fields.username),
                endpoint(&fields.host, fields.port),
                literal(database),
                trust("Mozilla public certificate authorities"),
            )
        } else if fields.mongo.is_some() {
            let trust = trust("Default trusted roots");
            format!(
                "MongoDB · {} · {environment}\nDatabase user    {}\nDatabase    {}\nAuthentication database    {}\nHost and port    {}\nRoute    {route}\nCertificate authority    {trust}",
                literal(&fields.name),
                literal(&fields.username),
                literal(database),
                literal(fields.authentication_database()),
                endpoint(&fields.host, fields.port)
            )
        } else {
            format!(
                "PostgreSQL · {} · {environment}\nDatabase role    {}\nDatabase    {}\nHost and port    {}\nRoute    {route}",
                literal(&fields.name),
                literal(&fields.username),
                literal(database),
                endpoint(&fields.host, fields.port)
            )
        };
        Self {
            target: format!("{target}\nCredential scope    Permitted databases on this server"),
            context,
            initial_session: context.native_available && fields.storage == ProfileStorage::Session,
            api_key: false,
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

/// Ask for an AI provider API key with the same native sheet, storage choices and zeroizing
/// handling as database credentials. `target` names the provider and endpoint.
pub async fn request_provider_key(
    window: &tauri::WebviewWindow,
    target: String,
    context: EntryContext,
) -> ResultChoice {
    let prompt = Prompt {
        target,
        context,
        initial_session: false,
        api_key: true,
    };
    let parent = window.clone();
    let (reply, result) = oneshot::channel();
    window
        .run_on_main_thread(move || platform::show(&parent, prompt, reply))
        .map_err(|_| OPEN_ERROR.to_owned())?;
    result
        .await
        .map_err(|_| "Native credential entry closed before returning a result.".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::{KeyProfileSettings, ProfileCaIdentity};

    #[test]
    fn key_prompt_names_the_configured_family_db_endpoint_acl_user_and_exact_trust() {
        let context = EntryContext {
            saved: false,
            replacing: false,
            native_available: false,
        };
        let mut f = ProfileFields {
            name: "Cache".into(),
            environment: ProfileEnvironment::Production,
            host: "::1".into(),
            port: 6381,
            database: "3".into(),
            username: "acl-reader".into(),
            storage: ProfileStorage::Session,
            transport: None,
            authentication: None,
            credential_scope: None,
            ssh: None,
            mongo: None,
            mysql: None,
            sqlserver: None,
            key: Some(KeyProfileSettings {
                engine: KeyProfileEngine::Redis,
                ca: None,
            }),
        };
        let public = Prompt::new(&f, context).target;
        for line in [
            "Redis · Cache · Production",
            "ACL user    acl-reader",
            "Host and port    [::1]:6381",
            "Logical database    DB 3",
            "Route    Direct · verified TLS",
            "TLS trust    Mozilla public certificate authorities",
            "Credential scope    Permitted databases on this server",
        ] {
            assert!(public.lines().any(|s| s == line));
        }
        let digest = "ab".repeat(32);
        f.key = Some(KeyProfileSettings {
            engine: KeyProfileEngine::Valkey,
            ca: Some(ProfileCaIdentity {
                name: "private.pem".into(),
                sha256: digest.clone(),
            }),
        });
        let private = Prompt::new(&f, context).target;
        assert!(private.starts_with("Valkey · Cache · Production\n"));
        assert!(private.ends_with(&format!(
            "TLS trust    private.pem\nSHA-256    {digest}\nCredential scope    Permitted databases on this server"
        )));
    }
}
