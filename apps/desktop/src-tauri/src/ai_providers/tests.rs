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
fn local_only_hides_off_device_providers_and_keeps_loopback_ones() {
    let directory = tempfile::tempdir().unwrap();
    let r = registry(directory.path());
    r.save_draft(draft(
        OpenAiCompatible,
        "http://127.0.0.1:1234/v1",
        "qwen2.5-7b-instruct",
    ))
    .unwrap();
    let codex = std::env::current_exe().unwrap();
    r.save_draft(draft(Codex, codex.to_str().unwrap(), "gpt-fixture"))
        .unwrap();
    let settings = r.list().unwrap();
    assert_eq!(settings.providers[0].key, AiKeyStatus::Optional);
    assert!(settings.providers[0].local && settings.providers[0].available);
    assert!(settings.providers[1].experimental && !settings.providers[1].local);
    assert_eq!(settings.providers[1].key, AiKeyStatus::NotRequired);
    assert_eq!(r.usable().1.len(), 2);
    let settings = r.set_local_only(true).unwrap();
    assert_eq!(
        settings.providers[1].status,
        "Hidden by the local-only setting."
    );
    let (local_only, usable) = r.usable();
    assert!(local_only);
    assert_eq!(usable.len(), 1);
    assert!(usable[0].descriptor.local);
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
