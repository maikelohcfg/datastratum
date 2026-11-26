use super::*;
use crate::{native_entry::EntryChoice, profile_fixture, profiles::id};
use datastratum_core::{EditorScope, EditorState, HistoryPolicy, ProfileStorage};
use datastratum_credentials::SecretValue;
use std::{env, time::Duration};

fn session_password() -> Option<EntryChoice> {
    Some(EntryChoice {
        storage: ProfileStorage::Session,
        secret: SecretValue::new(env::var("DS_PROFILE_READER_PASSWORD").unwrap().into_bytes()),
    })
}

async fn trusted_reader(profiles: &Profiles, owner: (Uuid, u32), ca: &[u8]) -> LiveDatabase {
    profiles
        .run(move |r| r.saved_material(owner))
        .await
        .unwrap()
        .connect(Some(ca))
        .await
        .unwrap()
}

async fn connect(host: &Workbench, profiles: &Profiles, owner: (Uuid, u32), ca: &[u8]) -> Uuid {
    let database = trusted_reader(profiles, owner, ca).await;
    let context = host
        .connect_saved(database, owner, profile_fixture::fields(false), profiles)
        .await
        .unwrap();
    let WorkbenchContext::Connected { target } = context else {
        panic!("expected saved connection")
    };
    assert_eq!(target.connection_revision, owner.1);
    id(&target.session_id).unwrap()
}

#[tokio::test]
#[ignore = "requires the private TLS profile fixture"]
async fn saved_profile_recovers_only_its_own_history_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let fields = profile_fixture::fields(false);
    let profiles = Profiles::new(directory.path().into());
    let saved = profiles
        .run({
            let fields = fields.clone();
            move |r| {
                let draft = id(&r.open(None)?.draft_id)?;
                r.accept_entry(draft, fields.clone(), session_password())?;
                r.save(draft, fields)
            }
        })
        .await
        .unwrap();
    let owner = (
        id(saved.profile_id.as_deref().unwrap()).unwrap(),
        saved.revision,
    );
    let host = Workbench::new(None);
    let catalog = connect(&host, &profiles, owner, &ca).await;
    let policy = HistoryPolicy {
        enabled: true,
        retention_days: 7,
    };
    host.with_history(catalog, async |h| h.set_policy(policy).await)
        .await
        .unwrap();
    // Supply the fixture's private CA only to its two native connections.
    // Tab registration, revision checks, execution and shutdown use the workbench.
    let opening = host.reserve_tab(catalog).await.unwrap();
    let live = trusted_reader(&profiles, owner, &ca).await;
    let tab = host
        .register_editor(catalog, opening, live, None)
        .await
        .unwrap();
    let editor = host
        .editor(catalog, id(&tab.editor_id).unwrap())
        .await
        .unwrap();
    let request = Uuid::new_v4();
    editor
        .start(
            None,
            request,
            "SELECT 'fixture-literal-to-remove'::text, sample_id FROM public.desktop_tls_sample;"
                .into(),
            0,
            0,
            EditorScope::Statement,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(batch) = editor.peek().batch
                && !batch.active
            {
                assert_eq!(batch.statements[0].state, EditorState::Completed);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let initial = host
        .with_history(catalog, async |h| h.detail(request).await)
        .await
        .unwrap()
        .unwrap();
    let draft = initial.template.unwrap();
    assert!(draft.contains(":history_value_1") && !draft.contains("fixture-literal-to-remove"));
    assert_eq!(initial.entry.session_id, tab.editor_id);
    host.disconnect(owner.0, catalog).await.unwrap();
    drop((editor, host, profiles));

    let reopened = Profiles::new(directory.path().into());
    let attached = reopened
        .run({
            let fields = fields.clone();
            move |r| {
                let saved = r.open(Some(owner.0))?;
                assert!(!saved.credential_attached);
                r.accept_entry(id(&saved.draft_id)?, fields, session_password())
            }
        })
        .await
        .unwrap();
    assert_eq!(attached.revision, owner.1);
    let host = Workbench::new(None);
    let new_catalog = connect(&host, &reopened, owner, &ca).await;
    assert_ne!(new_catalog, catalog);
    assert!(
        host.with_history(catalog, async |h| h.clear().await)
            .await
            .is_err()
    );
    assert_eq!(
        host.with_history(new_catalog, async |h| h.policy().await)
            .await
            .unwrap(),
        policy
    );
    let recovered = host
        .with_history(new_catalog, async |h| h.detail(request).await)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.entry, initial.entry);
    assert_eq!(recovered.template, Some(draft));

    // A real saved-profile edit invalidates the old session. Connecting to
    // the new revision gets a fresh disabled policy, even on the same endpoint.
    let new_revision = reopened
        .run(move |r| {
            let saved = r.open(Some(owner.0))?;
            let mut edited = fields;
            edited.name = "Updated fixture".into();
            Ok(r.save(id(&saved.draft_id)?, edited)?.revision)
        })
        .await
        .unwrap();
    assert!(
        host.with_history(new_catalog, async |h| h.detail(request).await)
            .await
            .is_err()
    );
    let new_owner = (owner.0, new_revision);
    let database = trusted_reader(&reopened, new_owner, &ca).await;
    let reopened_fields = reopened
        .run(move |r| Ok(r.open(Some(owner.0))?.fields))
        .await
        .unwrap();
    let WorkbenchContext::Connected { target } = host
        .connect_saved(database, new_owner, reopened_fields, &reopened)
        .await
        .unwrap()
    else {
        panic!("expected revised connection")
    };
    let revised = id(&target.session_id).unwrap();
    assert_eq!(
        host.with_history(revised, async |h| h.policy().await)
            .await
            .unwrap(),
        HistoryPolicy::default()
    );
    assert!(
        host.with_history(revised, async |h| h.detail(request).await)
            .await
            .unwrap()
            .is_none()
    );
    host.disconnect(owner.0, revised).await.unwrap();
}
