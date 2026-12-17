use super::*;
use datastratum_core::AiProviderKind::{Anthropic, Codex, Ollama, OpenAiCompatible};

fn draft(kind: AiProviderKind, endpoint: &str, model: &str) -> AiProviderDraft {
    AiProviderDraft {
        id: None,
        kind,
        label: "Fixture".into(),
        endpoint: endpoint.into(),
        model: model.into(),
    }
}

/// An executable file where the test registry detects Codex.
fn fake_codex(directory: &Path) -> PathBuf {
    let path = directory.join(codex_location::EXECUTABLE);
    std::fs::write(&path, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    path
}

fn registry(directory: &Path) -> AiProviders {
    AiProviders::with_test_vault(directory, Some(CredentialVault::session_only()))
}

#[test]
fn keys_stay_native_and_gate_availability() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let settings = r
        .save_draft(draft(
            Anthropic,
            "https://api.anthropic.com",
            "claude-fixture",
        ))
        .unwrap();
    let entry = &settings.providers[0];
    assert_eq!(
        (entry.key, entry.available, entry.local),
        (AiKeyStatus::Missing, false, false)
    );
    assert_eq!(entry.status, "Enter an API key.");
    assert!(r.usable().1.is_empty());

    let settings = r
        .store_test_key(&entry.id, "sk-ant-fixture-key", ProfileStorage::Session)
        .unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Session);
    assert!(settings.providers[0].available);
    // Serialized settings and the persisted file contain only a reference.
    let wire = serde_json::to_string(&settings).unwrap();
    let file = std::fs::read_to_string(directory.path().join(FILE)).unwrap();
    for text in [&wire, &file] {
        assert!(!text.contains("sk-ant-fixture-key"));
    }
    assert!(file.contains("\"credential\": \"session:"));
    let (_, usable) = r.usable();
    assert_eq!(usable.len(), 1);
    assert_eq!(
        usable[0].secret.as_ref().unwrap().expose(),
        b"sk-ant-fixture-key"
    );
    assert_eq!(usable[0].descriptor.kind, Anthropic);
    assert!(!usable[0].descriptor.local);

    // Removing the key disables the provider.
    let settings = r.remove_key(&entry.id).unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Missing);
    assert!(r.usable().1.is_empty());
}

#[test]
fn changing_the_endpoint_deletes_the_key_so_it_cannot_be_redirected() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let id = r
        .save_draft(draft(
            OpenAiCompatible,
            "https://api.openai.com/v1",
            "gpt-fixture",
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    r.store_test_key(&id, "sk-fixture", ProfileStorage::Session)
        .unwrap();
    // Relabelling or changing the model keeps the key.
    let mut same = draft(OpenAiCompatible, "https://api.openai.com/v1", "gpt-other");
    same.id = Some(id.clone());
    same.label = "Renamed".into();
    assert_eq!(
        r.save_draft(same).unwrap().providers[0].key,
        AiKeyStatus::Session
    );
    let mut moved = draft(OpenAiCompatible, "https://attacker.example/v1", "gpt-other");
    moved.id = Some(id.clone());
    let settings = r.save_draft(moved).unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Missing);
    assert!(r.usable().1.is_empty());
}

#[test]
fn local_only_keeps_loopback_ollama_and_refuses_endpoints_that_may_forward() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    // A loopback OpenAI-compatible endpoint can be a gateway or a tunnel: it may run without a key,
    // but DataStratum cannot see where it forwards requests, so it is not local.
    r.save_draft(draft(
        OpenAiCompatible,
        "http://127.0.0.1:1234/v1",
        "qwen2.5-7b-instruct",
    ))
    .unwrap();
    let codex = fake_codex(directory.path());
    r.save_draft(draft(Codex, codex.to_str().unwrap(), "gpt-fixture"))
        .unwrap();
    // A loopback Ollama endpoint has its model checked to be local before every request.
    r.save_draft(draft(Ollama, "http://127.0.0.1:11434", "qwen2.5:1.5b"))
        .unwrap();
    let settings = r.list().unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Optional);
    assert!(!settings.providers[0].local && settings.providers[0].available);
    assert!(settings.providers[1].experimental && !settings.providers[1].local);
    assert_eq!(settings.providers[1].key, AiKeyStatus::NotRequired);
    assert!(settings.providers[2].local && settings.providers[2].available);
    assert_eq!(r.usable().1.len(), 3);
    let settings = r.set_local_only(true).unwrap();
    // A saved forwarding endpoint is refused with the reason, never used silently.
    assert!(!settings.providers[0].available);
    assert_eq!(settings.providers[0].status, FORWARDS_LOCAL_ONLY);
    assert_eq!(
        settings.providers[1].status,
        "Hidden by the local-only setting."
    );
    assert!(settings.providers[2].available);
    let (local_only, usable) = r.usable();
    assert!(local_only);
    assert_eq!(usable.len(), 1);
    assert!(usable[0].descriptor.local);
    assert_eq!(usable[0].descriptor.kind, Ollama);
    // Settings persist across a restart; session keys do not.
    let reopened = registry(directory.path());
    assert!(reopened.list().unwrap().local_only);
}

#[test]
fn drafts_are_validated_natively() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    for bad in [
        draft(OpenAiCompatible, "http://api.example.com/v1", ""),
        draft(OpenAiCompatible, "https://u:p@api.example.com/v1", ""),
        draft(Anthropic, "https://api.anthropic.com/v1", ""),
        draft(Codex, "codex", ""),
        draft(Ollama, "http://127.0.0.1:11434", "bad model"),
        draft(Ollama, "http://127.0.0.1:11434", "qwen3:cloud"),
    ] {
        assert!(r.save_draft(bad).is_err());
    }
    let mut label = draft(Ollama, "http://127.0.0.1:11434", "");
    label.label = "Spoof\u{202e}".into();
    assert!(r.save_draft(label).is_err());
    assert!(r.list().unwrap().providers.is_empty());
    let entry = &r
        .save_draft(draft(Ollama, "http://127.0.0.1:11434", ""))
        .unwrap()
        .providers[0];
    assert_eq!(entry.status, "Choose a model.");
    assert!(r.remove(&entry.id).unwrap().providers.is_empty());
}

/// Serves one non-streamed OpenAI-compatible tool call and returns the raw request it received.
async fn one_completion(listener: tokio::net::TcpListener) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut request = vec![];
    let mut buffer = [0; 8192];
    loop {
        let n = socket.read(&mut buffer).await.unwrap();
        request.extend_from_slice(&buffer[..n]);
        let text = String::from_utf8_lossy(&request);
        if let Some(head) = text.find("\r\n\r\n") {
            let length = text[..head]
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            if request.len() >= head + 4 + length {
                break;
            }
        }
        assert!(n > 0, "incomplete request");
    }
    let body = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"describe_object","arguments":"{\"object\":\"public.orders\",\"columns\":[\"id\"]}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":9,"completion_tokens":4}}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    request
}

#[tokio::test(flavor = "current_thread")]
async fn a_configured_provider_route_sends_the_reviewed_bytes_with_its_native_key() {
    use datastratum_ai_provider::{Envelope, Reply, Scope, dispatch_checked};
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let settings = r
        .save_draft(draft(OpenAiCompatible, &endpoint, "fixture-model"))
        .unwrap();
    let id = settings.providers[0].id.clone();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Optional);
    r.store_test_key(&id, "sk-local-fixture", ProfileStorage::Session)
        .unwrap();
    let (_, mut usable) = r.usable();
    let route = usable.remove(0);
    assert_eq!(route.descriptor.kind, OpenAiCompatible);
    // A loopback OpenAI-compatible endpoint may forward requests, so it is not labelled local.
    assert!(!route.descriptor.local && !route.descriptor.experimental);
    let scope = Scope {
        object: "public.orders".into(),
        columns: vec!["id".into()],
    };
    let first = Envelope::first(&route.recipient, "Describe id.", scope).unwrap();
    assert!(!first.json().contains("sk-local-fixture"));
    let server = tokio::spawn(one_completion(listener));
    let secret = route
        .secret
        .as_ref()
        .map(|s| std::str::from_utf8(s.expose()).unwrap().to_owned());
    let reply = dispatch_checked(&first, secret.as_deref(), || async { true })
        .await
        .unwrap();
    assert!(matches!(reply, Reply::Tool(_)));
    let request = server.await.unwrap();
    let split = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&request[..split]).to_ascii_lowercase();
    assert!(head.starts_with("post /v1/chat/completions http/1.1"));
    assert!(head.contains("authorization: bearer sk-local-fixture"));
    assert_eq!(&request[split + 4..], first.json().as_bytes());
}

#[test]
fn a_key_entered_while_the_endpoint_changes_is_not_stored_for_the_new_endpoint() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let id = r
        .save_draft(draft(
            OpenAiCompatible,
            "https://api.openai.com/v1",
            "gpt-fixture",
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    // The native sheet shows this endpoint while the operator types the key.
    let (uuid, prompt, _, shown) = r.key_target(&id).unwrap();
    assert!(prompt.contains("api.openai.com"));
    // Meanwhile the WebView moves the provider elsewhere.
    let mut moved = draft(
        OpenAiCompatible,
        "https://attacker.example/v1",
        "gpt-fixture",
    );
    moved.id = Some(id.clone());
    r.save_draft(moved).unwrap();
    let choice = crate::native_entry::EntryChoice {
        secret: SecretValue::new(b"sk-fixture".to_vec()),
        storage: ProfileStorage::Session,
    };
    assert!(r.store_key(uuid, shown, choice).is_err());
    assert_eq!(r.list().unwrap().providers[0].key, AiKeyStatus::Missing);
    assert!(r.usable().1.is_empty());
}

#[test]
fn an_edited_settings_file_cannot_redirect_or_borrow_a_vault_key() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let id = r
        .save_draft(draft(
            OpenAiCompatible,
            "https://api.openai.com/v1",
            "gpt-fixture",
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    r.store_test_key(&id, "sk-fixture", ProfileStorage::Session)
        .unwrap();
    assert_eq!(r.usable().1.len(), 1);
    let path = directory.path().join(FILE);
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // Reload the file as a restart would; the vault item outlives the process.
    let reload = |value: &serde_json::Value| {
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        *lock(&r.file) = None;
        lock(&r.cache).clear();
    };

    // The endpoint is edited by hand while the vault reference is kept.
    let mut moved = original.clone();
    moved["providers"][0]["endpoint"] = "https://attacker.example/v1".into();
    reload(&moved);
    assert!(r.usable().1.is_empty());
    assert_eq!(r.list().unwrap().providers[0].key, AiKeyStatus::Missing);

    // Another vault item, such as a database password, is neither sent nor deleted.
    let foreign = r
        .session
        .create(&SecretValue::new(b"database-password".to_vec()))
        .unwrap();
    let mut borrowed = original.clone();
    borrowed["providers"][0]["credential"] = foreign.to_string().into();
    reload(&borrowed);
    assert!(r.usable().1.is_empty());
    assert!(r.remove(&id).unwrap().providers.is_empty());
    assert_eq!(
        r.session.resolve(foreign).unwrap().expose(),
        b"database-password"
    );
}

#[test]
fn only_the_natively_detected_codex_can_be_configured_or_started() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    // Not yet installed where DataStratum looks.
    let detected = directory.path().join(codex_location::EXECUTABLE);
    assert!(
        r.save_draft(draft(Codex, detected.to_str().unwrap(), ""))
            .is_err()
    );
    assert_eq!(r.list().unwrap().codex_path, None);
    fake_codex(directory.path());
    assert_eq!(r.list().unwrap().codex_path.as_deref(), detected.to_str());
    // Another executable, even one named codex, is refused.
    let elsewhere = tempfile::tempdir().unwrap();
    let other = fake_codex(elsewhere.path());
    let shell = std::env::current_exe().unwrap();
    for path in [&other, &shell] {
        assert_eq!(
            r.save_draft(draft(Codex, path.to_str().unwrap(), ""))
                .unwrap_err(),
            CODEX_NOT_DETECTED
        );
    }
    let settings = r
        .save_draft(draft(Codex, detected.to_str().unwrap(), "gpt-fixture"))
        .unwrap();
    assert!(settings.providers[0].available);
    // A settings file edited to name another executable is neither listed nor started.
    let file = directory.path().join(FILE);
    let text = std::fs::read_to_string(&file).unwrap().replace(
        &serde_json::to_string(detected.to_str().unwrap()).unwrap(),
        &serde_json::to_string(other.to_str().unwrap()).unwrap(),
    );
    std::fs::write(&file, text).unwrap();
    let r = registry(directory.path());
    let settings = r.list().unwrap();
    assert!(!settings.providers[0].available);
    assert!(r.usable().1.is_empty());
    let id = settings.providers[0].id.clone();
    assert_eq!(
        tauri::async_runtime::block_on(r.models(&id)).unwrap_err(),
        CODEX_NOT_DETECTED
    );
}

#[test]
fn local_only_blocks_model_listing_for_off_device_providers() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let settings = r
        .save_draft(draft(Anthropic, "https://api.anthropic.com", ""))
        .unwrap();
    let remote = settings.providers[0].id.clone();
    r.store_test_key(&remote, "sk-ant-fixture-key", ProfileStorage::Session)
        .unwrap();
    // Nothing listens here; a loopback listing fails only when it connects.
    let settings = r
        .save_draft(draft(OpenAiCompatible, "http://127.0.0.1:9/v1", ""))
        .unwrap();
    let local = settings.providers[1].id.clone();
    r.set_local_only(true).unwrap();
    let list = |id: &str| tauri::async_runtime::block_on(r.models(id));
    assert_eq!(list(&remote).unwrap_err(), LISTING_LOCAL_ONLY);
    assert_ne!(list(&local).unwrap_err(), LISTING_LOCAL_ONLY);
}

#[test]
fn the_key_sheet_shows_the_host_the_connection_uses() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let settings = r
        .save_draft(draft(
            OpenAiCompatible,
            "https://API.Fixture.Example:443/v1",
            "",
        ))
        .unwrap();
    let (_, text, _, _) = r.key_target(&settings.providers[0].id).unwrap();
    assert!(
        text.contains("Endpoint    https://api.fixture.example/v1/chat/completions"),
        "{text}"
    );
    assert!(text.contains("Host    api.fixture.example\n"), "{text}");
    assert!(!text.contains("Example") && !text.contains(":443"));
}

#[test]
fn an_explicitly_chosen_codex_is_checked_like_a_detected_one() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let elsewhere = tempfile::tempdir().unwrap();
    let chosen = fake_codex(elsewhere.path());
    // Only a regular executable named like Codex is accepted.
    for path in [
        std::env::current_exe().unwrap(),
        elsewhere.path().to_owned(),
    ] {
        assert!(r.choose_codex(&path).is_err());
    }
    assert_eq!(r.list().unwrap().codex_path, None);
    let settings = r.choose_codex(&chosen).unwrap();
    assert_eq!(settings.codex_path.as_deref(), chosen.to_str());
    assert_eq!(settings.codex_refusal, None);
    let settings = r
        .save_draft(draft(Codex, chosen.to_str().unwrap(), "gpt-fixture"))
        .unwrap();
    assert!(settings.providers[0].available);
    // The choice is kept natively across restarts. What starts is the canonical file checked.
    let r = registry(directory.path());
    assert!(r.list().unwrap().providers[0].available);
    let usable = r.usable().1;
    assert_eq!(usable.len(), 1);
    assert_eq!(
        Path::new(usable[0].recipient.endpoint()),
        std::fs::canonicalize(&chosen).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let set = |mode| {
            std::fs::set_permissions(elsewhere.path(), std::fs::Permissions::from_mode(mode))
                .unwrap()
        };
        // Once another account could replace it, it is neither listed nor started.
        set(0o777);
        let settings = r.list().unwrap();
        assert!(!settings.providers[0].available);
        assert_eq!(settings.codex_path, None);
        assert!(
            settings
                .codex_refusal
                .unwrap()
                .contains("another account can change")
        );
        assert!(r.usable().1.is_empty());
        assert!(
            r.choose_codex(&chosen)
                .unwrap_err()
                .contains("another account can change")
        );
        set(0o700);
        assert!(r.list().unwrap().providers[0].available);
    }
}

#[cfg(unix)]
#[test]
fn a_detected_codex_that_others_can_replace_is_refused_with_a_reason() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    let detected = fake_codex(directory.path());
    assert_eq!(r.list().unwrap().codex_path.as_deref(), detected.to_str());
    std::fs::set_permissions(&detected, std::fs::Permissions::from_mode(0o722)).unwrap();
    let settings = r.list().unwrap();
    assert_eq!(settings.codex_path, None);
    let reason = settings.codex_refusal.unwrap();
    assert!(reason.contains(detected.to_str().unwrap()), "{reason}");
    assert!(
        r.save_draft(draft(Codex, detected.to_str().unwrap(), ""))
            .is_err()
    );
}

/// Run inside a private D-Bus session with an unlocked GNOME Keyring; see
/// `docs/verification/ai-providers.md`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "stores, reads and deletes one AI provider key in a private Secret Service collection"]
fn provider_keys_round_trip_through_the_secret_service() {
    let key = "sk-ant-secret-service-fixture";
    let vault = CredentialVault::open_accessible_native().expect("an unlocked Secret Service");
    let directory = tempfile::tempdir().unwrap();
    let r = AiProviders::with_test_vault(directory.path(), Some(vault));
    let settings = r
        .save_draft(draft(
            Anthropic,
            "https://api.anthropic.com",
            "claude-fixture",
        ))
        .unwrap();
    let id = settings.providers[0].id.clone();
    let settings = r.store_test_key(&id, key, ProfileStorage::Native).unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Stored);
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.path().join(FILE)).unwrap()).unwrap();
    let reference: CredentialRef = file["providers"][0]["credential"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(!file.to_string().contains(key));
    // The Secret Service item holds the endpoint binding ahead of the key.
    let reader = CredentialVault::native().unwrap();
    let item = reader.resolve(reference).unwrap();
    assert_eq!(item.expose().len(), 32 + key.len());
    assert!(item.expose().ends_with(key.as_bytes()));
    // A new registry, with nothing cached, reads the key back from the Secret Service.
    let r =
        AiProviders::with_test_vault(directory.path(), Some(CredentialVault::native().unwrap()));
    let (_, usable) = r.usable();
    assert_eq!(usable.len(), 1);
    assert_eq!(usable[0].secret.as_ref().unwrap().expose(), key.as_bytes());
    // Removing the key deletes the Secret Service item.
    assert_eq!(
        r.remove_key(&id).unwrap().providers[0].key,
        AiKeyStatus::Missing
    );
    assert!(reader.resolve(reference).is_err());
}
