use super::*;
use std::path::Path;

const TEST_CA: &[u8] = include_bytes!("../../../../../crates/profiles/tests/fixtures/mongo-ca.pem");

impl Registry {
    /// Simulate a vault becoming unavailable after a successful fixture connection.
    pub(crate) fn forget_session_password_for_test(&self, profile: Uuid) {
        let saved = self.store.get(profile).unwrap();
        assert_eq!(saved.fields.storage, ProfileStorage::Session);
        self.session.remove(saved.credential.unwrap()).unwrap();
    }
}

fn registry(directory: &Path, native: Option<CredentialVault>) -> Registry {
    Registry {
        store: ProfileStore::open(&directory.join("profiles.sqlite")).unwrap(),
        native,
        session: CredentialVault::session_only(),
        drafts: HashMap::new(),
        overrides: HashMap::new(),
        login: None,
        lease_only: false,
    }
}

fn fields(storage: ProfileStorage) -> ProfileFields {
    ProfileFields {
        name: "Fixture staging".into(),
        environment: ProfileEnvironment::Staging,
        host: "database.example.invalid".into(),
        port: 5432,
        database: "catalog".into(),
        username: "reader".into(),
        storage,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: None,
        mysql: None,
        sqlserver: None,
        key: None,
    }
}

fn open(registry: &mut Registry, profile: Option<Uuid>) -> Uuid {
    id(&registry.open(profile).unwrap().draft_id).unwrap()
}

fn choice(storage: ProfileStorage, bytes: &[u8]) -> Option<EntryChoice> {
    Some(EntryChoice {
        secret: SecretValue::new(bytes.to_vec()),
        storage,
    })
}

fn fixture_secret() -> [u8; 16] {
    *Uuid::new_v4().as_bytes()
}

#[test]
fn legacy_and_explicit_profiles_keep_mongo_login_while_opening_sibling_databases() {
    use datastratum_core::{ProfileCredentialScope, ProfileTransport};

    let directory = tempfile::tempdir().unwrap();
    let mut registry = registry(directory.path(), None);
    for scope in [
        None,
        Some(ProfileCredentialScope::Database),
        Some(ProfileCredentialScope::Server),
    ] {
        let draft = registry
            .open_engine(None, Some(ProfileEngine::Mongodb))
            .unwrap();
        let draft = id(&draft.draft_id).unwrap();
        let mut original = fields(ProfileStorage::Session);
        original.mongo = Some(Default::default());
        original.credential_scope = scope;
        let password = fixture_secret();
        registry
            .accept_entry(
                draft,
                original.clone(),
                choice(ProfileStorage::Session, &password),
            )
            .unwrap();
        let saved = registry.save(draft, original.clone()).unwrap();
        let profile = id(saved.profile_id.as_deref().unwrap()).unwrap();
        let owner = (profile, saved.revision);
        let reference = registry.store.get(profile).unwrap().credential.unwrap();

        let selected = registry
            .saved_material_for_database(owner, "other")
            .unwrap();
        assert_eq!(selected.fields.database, "other");
        assert_eq!(selected.fields.authentication_database(), "catalog");
        assert!(
            selected
                .secret
                .is_some_and(|secret| secret.expose() == password)
        );
        assert!(selected.fields.uses_tls());
        assert!(
            registry
                .saved_material_for_database(owner, "bad.name")
                .is_err()
        );
        assert_eq!(registry.saved_material(owner).unwrap().fields, original);
        let retained = registry.store.get(profile).unwrap();
        assert_eq!(retained.revision, owner.1);
        assert_eq!(retained.credential, Some(reference));

        let mut changed = original.clone();
        changed.transport = Some(ProfileTransport::Plain);
        assert!(
            registry
                .material(draft, &changed, false)
                .unwrap()
                .0
                .secret
                .is_none()
        );
        changed = original;
        changed.database = "other".into();
        assert!(
            registry
                .material(draft, &changed, false)
                .unwrap()
                .0
                .secret
                .is_none()
        );
        changed.mongo.as_mut().unwrap().auth_database = Some("catalog".into());
        assert_material(&registry, draft, &changed, false, &password);
        registry.discard(draft).unwrap();
    }
}

#[tokio::test]
async fn established_login_reuses_only_its_own_windows_live_profile_revision() {
    use crate::{
        workbench::Workbench,
        workspaces::{Workspaces, held::Held},
    };

    let directory = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(directory.path().into());
    let mut state = registry(directory.path(), None);
    let password = fixture_secret();
    let reference = state
        .session
        .create(&SecretValue::new(password.to_vec()))
        .unwrap();
    let saved = state
        .store
        .save(None, fields(ProfileStorage::Session), Some(reference))
        .unwrap()
        .profile;
    let owner = (saved.id, saved.revision);
    let login = ServerLogin::capture(owner, &state.saved_material(owner).unwrap());
    // A remembered MCP approval must never silently resolve a credential,
    // even when the saved secret is still available.
    state.lease_only = true;
    assert!(state.saved_material(owner).is_err());
    state.lease_only = false;
    // Simulate a vault that no longer answers after the initial login.
    state.session.remove(reference).unwrap();
    *profiles.state.lock().unwrap() = Some(state);

    let workspaces = Workspaces::single(Workbench::new(None));
    let main = workspaces.sole();
    let other = workspaces.register_window("other-test-window").unwrap();
    for workspace in [&main, &other] {
        workspace.mongo.publish_for_test(Held::connection(
            owner.0.to_string(),
            owner.1,
            workspace.key().to_string(),
            true,
        ));
    }
    main.retain_server_login(login);
    let read = |profiles: Profiles| async move {
        profiles
            .run(move |registry| registry.saved_material_for_database(owner, "other"))
            .await
    };
    let mut scoped = profiles.with_login_from(&main);
    scoped.require_established_login();
    let selected = read(scoped).await.unwrap();
    assert!(
        selected
            .secret
            .is_some_and(|secret| secret.expose() == password)
    );
    assert!(read(profiles.with_login_from(&other)).await.is_err());
    assert!(read(profiles.clone()).await.is_err());

    main.mongo.publish_for_test(Held::default());
    assert!(read(profiles.with_login_from(&main)).await.is_err());
}

#[test]
fn key_drafts_hold_trust_and_credentials_only_for_the_approved_server_and_revision() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = registry(dir.path(), None);
    let selected = SelectedCa::from_bytes("private.pem", TEST_CA.to_vec()).unwrap();
    for (engine, other) in [
        (ProfileEngine::Redis, ProfileEngine::Valkey),
        (ProfileEngine::Valkey, ProfileEngine::Redis),
    ] {
        let new = registry.open_engine(None, Some(engine)).unwrap();
        let draft = id(&new.draft_id).unwrap();
        assert_eq!((new.fields.port, new.fields.database.as_str()), (6379, "0"));
        assert!(registry.can_select_ca(draft, &new.fields).is_ok());
        let mut f = ProfileFields {
            key: new.fields.key,
            port: 6379,
            database: "3".into(),
            ..fields(ProfileStorage::Session)
        };
        let another = id(&registry.open_engine(None, Some(engine)).unwrap().draft_id).unwrap();
        let other_engine = registry.open_engine(None, Some(other)).unwrap();
        assert!(registry.can_select_ca(draft, &other_engine.fields).is_err());
        f.mongo = Some(Default::default());
        assert!(registry.view(draft, f.clone()).is_err());
        assert!(registry.can_select_ca(draft, &f).is_err());
        assert!(registry.credential_target(draft, &f).is_err());
        f.mongo = None;
        let mut selected_fields = registry
            .select_ca(draft, f.clone(), selected.clone())
            .unwrap()
            .fields;
        assert!(registry.save(another, selected_fields.clone()).is_err());
        assert!(registry.material(another, &selected_fields, false).is_err());
        assert!(
            registry
                .credential_target(another, &selected_fields)
                .is_err()
        );
        let secret = fixture_secret();
        let staged = registry
            .accept_entry(
                draft,
                selected_fields.clone(),
                choice(ProfileStorage::Session, &secret),
            )
            .unwrap();
        assert!(staged.credential_pending);
        let mut changed = selected_fields.clone();
        changed.database = "0".into();
        let material = registry.material(draft, &changed, false).unwrap().0;
        assert!(
            material
                .secret
                .is_some_and(|value| value.expose() == secret)
        );
        assert_eq!(material.ca.as_deref(), Some(TEST_CA));
        assert!(
            registry
                .material(draft, &f, false)
                .unwrap()
                .0
                .secret
                .is_none()
        );
        selected_fields.name = "A different display name".into();
        selected_fields.environment = ProfileEnvironment::Production;
        let saved = registry.save(draft, selected_fields.clone()).unwrap();
        let profile = id(&saved.profile_id.unwrap()).unwrap();
        let owner = (profile, saved.revision);
        let material = registry.saved_material(owner).unwrap();
        assert_eq!(material.fields.engine(), engine);
        assert_eq!(material.fields.database, "3");
        assert_eq!(material.ca.as_deref(), Some(TEST_CA));
        assert!(material.secret.unwrap().expose() == secret);
        assert!(registry.open_engine(Some(profile), Some(other)).is_err());
        let old = id(&registry.open_engine(Some(profile), None).unwrap().draft_id).unwrap();
        let mut changed = selected_fields.clone();
        changed.database = "4".into();
        let mut external = ProfileStore::open(&dir.path().join("profiles.sqlite")).unwrap();
        external.save(Some(owner), changed, None).unwrap();
        assert!(registry.credential_target(old, &selected_fields).is_err());
        assert!(registry.can_select_ca(old, &selected_fields).is_err());
        assert!(registry.material(old, &selected_fields, false).is_err());
        assert!(registry.material(old, &selected_fields, true).is_err());
        assert!(registry.save(old, selected_fields).is_err());
        assert!(registry.saved_material(owner).is_err());
    }
}

#[test]
fn mongo_drafts_bind_ca_capabilities_credential_targets_and_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = registry(dir.path(), None);
    let open = registry
        .open_engine(None, Some(ProfileEngine::Mongodb))
        .unwrap();
    let draft = id(&open.draft_id).unwrap();
    let other = id(&registry
        .open_engine(None, Some(ProfileEngine::Mongodb))
        .unwrap()
        .draft_id)
    .unwrap();
    let pg = id(&registry.open(None).unwrap().draft_id).unwrap();
    assert_eq!(open.fields.port, 27017);
    assert!(registry.can_select_ca(draft, &open.fields).is_ok());
    assert!(registry.can_select_ca(pg, &open.fields).is_err());

    let mut f = fields(ProfileStorage::Session);
    f.port = 27017;
    f.mongo = open.fields.mongo;
    let file = dir.path().join("private-ca.pem");
    std::fs::write(&file, TEST_CA).unwrap();
    let chosen = registry
        .select_ca(draft, f.clone(), SelectedCa::read(&file).unwrap())
        .unwrap()
        .fields;
    std::fs::write(&file, b"changed").unwrap();
    assert!(registry.material(other, &chosen, false).is_err());
    assert!(registry.save(other, chosen.clone()).is_err());
    assert!(registry.credential_target(other, &chosen).is_err());
    assert!(registry.can_select_ca(other, &chosen).is_err());
    assert!(registry.credential_target(pg, &chosen).is_err());
    let mut fake = chosen.clone();
    fake.mongo.as_mut().unwrap().ca.as_mut().unwrap().name = "unselected.pem".into();
    assert!(registry.material(draft, &fake, false).is_err());
    assert!(
        registry
            .save(draft, fields(ProfileStorage::Session))
            .is_err()
    );
    let secret = fixture_secret();
    let staged = registry
        .accept_entry(
            draft,
            chosen.clone(),
            choice(ProfileStorage::Session, &secret),
        )
        .unwrap();
    assert!(staged.credential_pending);
    let mut other_source = chosen.clone();
    other_source.mongo.as_mut().unwrap().auth_database = Some("admin".into());
    let (m, _) = registry.material(draft, &other_source, false).unwrap();
    assert!(m.secret.is_none());
    assert_eq!(m.ca.as_deref(), Some(TEST_CA));
    let (m, _) = registry.material(draft, &f, false).unwrap();
    assert!(m.secret.is_none() && m.ca.is_none());
    let mut same_source = chosen.clone();
    same_source.mongo.as_mut().unwrap().auth_database = Some(chosen.database.clone());
    let saved = registry.save(draft, same_source.clone()).unwrap();
    let profile = id(saved.profile_id.as_deref().unwrap()).unwrap();
    let owner = (profile, saved.revision);
    let material = registry.saved_material(owner).unwrap();
    assert_eq!(material.ca.as_deref(), Some(TEST_CA));
    assert!(material.secret.unwrap().expose() == secret);
    assert!(
        registry
            .open_engine(Some(profile), Some(ProfileEngine::Postgresql))
            .is_err()
    );

    let reopened = registry.open_engine(Some(profile), None).unwrap();
    let reopened_id = id(&reopened.draft_id).unwrap();
    let mut new_name = reopened.fields.clone();
    new_name.name = "Changed externally".into();
    ProfileStore::open(&dir.path().join("profiles.sqlite"))
        .unwrap()
        .save(Some(owner), new_name, None)
        .unwrap();
    assert!(registry.can_select_ca(reopened_id, &same_source).is_err());
    assert!(
        registry
            .credential_target(reopened_id, &same_source)
            .is_err()
    );
    assert!(registry.material(reopened_id, &same_source, false).is_err());
    assert!(registry.saved_material(owner).is_err());
}

fn assert_material(
    registry: &Registry,
    draft: Uuid,
    fields: &ProfileFields,
    saved: bool,
    bytes: &[u8],
) {
    let (material, _) = registry.material(draft, fields, saved).unwrap();
    // Failing assertions must not print credentials.
    assert!(material.secret.is_some_and(|s| s.expose() == bytes));
}

#[test]
fn new_entry_is_staged_for_its_exact_target_and_discard_is_local() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let draft = open(&mut r, None);
    let original = fields(ProfileStorage::Session);
    let bytes = fixture_secret();
    let initial = r.credential_target(draft, &original).unwrap();
    assert!(!initial.saved && !initial.replacing);
    let cancelled = r.accept_entry(draft, original.clone(), None).unwrap();
    assert!(!cancelled.credential_attached);
    let staged = r
        .accept_entry(
            draft,
            original.clone(),
            choice(ProfileStorage::Session, &bytes),
        )
        .unwrap();
    assert!(staged.credential_pending && staged.credential_attached);
    assert!(staged.profile_id.is_none());
    assert!(r.summary(None).unwrap().is_empty());
    assert_material(&r, draft, &original, false, &bytes);
    assert!(r.material(draft, &original, true).is_err());

    let mut other = original.clone();
    other.username = "other_reader".into();
    assert!(!r.view(draft, other.clone()).unwrap().credential_attached);
    assert!(r.material(draft, &other, false).unwrap().0.secret.is_none());
    let mut relabeled = original.clone();
    relabeled.name = "Renamed staging".into();
    assert_material(&r, draft, &relabeled, false, &bytes);
    assert!(r.credential_target(draft, &original).unwrap().replacing);
    assert!(
        r.accept_entry(draft, original.clone(), None)
            .unwrap()
            .credential_pending
    );
    r.discard(draft).unwrap();
    assert!(r.material(draft, &original, false).is_err());
    assert!(r.store.list(None, 1).unwrap().is_empty());
}

#[test]
fn saved_entry_is_immediate_edited_entry_waits_and_stale_prompt_cannot_write() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let f = fields(ProfileStorage::Session);
    let first = open(&mut r, None);
    let saved = r.save(first, f.clone()).unwrap();
    let profile = id(saved.profile_id.as_deref().unwrap()).unwrap();
    let stale = open(&mut r, Some(profile));
    assert!(r.credential_target(stale, &f).unwrap().saved);
    let one = fixture_secret();
    let now = r
        .accept_entry(first, f.clone(), choice(ProfileStorage::Session, &one))
        .unwrap();
    assert_eq!(now.revision, 2);
    assert!(now.credential_attached && !now.credential_pending);
    assert_material(&r, first, &f, true, &one);
    let old_ref = r.store.get(profile).unwrap().credential.unwrap();
    let two = fixture_secret();
    assert!(
        r.accept_entry(stale, f.clone(), choice(ProfileStorage::Session, &two))
            .is_err()
    );
    assert!(r.material(stale, &f, true).is_err());
    assert_eq!(r.store.get(profile).unwrap().revision, 2);
    let cancel = r.accept_entry(first, f.clone(), None).unwrap();
    assert_eq!(cancel.revision, 2);
    assert_material(&r, first, &f, true, &one);

    let mut edited = f.clone();
    edited.name = "Changed label".into();
    let ctx = r.credential_target(first, &edited).unwrap();
    assert!(!ctx.saved && ctx.replacing);
    let pending = r
        .accept_entry(first, edited.clone(), choice(ProfileStorage::Session, &two))
        .unwrap();
    assert!(pending.credential_pending);
    assert_eq!(r.store.get(profile).unwrap().credential, Some(old_ref));
    assert_material(&r, first, &edited, false, &two);
    assert!(r.material(first, &edited, true).is_err());
    r.discard(first).unwrap();
    let reopened = open(&mut r, Some(profile));
    assert_material(&r, reopened, &f, true, &one);
    let now = r
        .accept_entry(reopened, f.clone(), choice(ProfileStorage::Session, &two))
        .unwrap();
    assert_eq!(now.revision, 3);
    assert!(matches!(
        r.session.resolve(old_ref),
        Err(VaultError::Missing)
    ));
    assert_material(&r, reopened, &f, true, &two);
}

#[test]
fn reentering_an_expired_session_credential_preserves_the_saved_revision() {
    let directory = tempfile::tempdir().unwrap();
    let f = fields(ProfileStorage::Session);
    let mut first = registry(directory.path(), None);
    let draft = open(&mut first, None);
    first
        .accept_entry(
            draft,
            f.clone(),
            choice(ProfileStorage::Session, &fixture_secret()),
        )
        .unwrap();
    let saved = first.save(draft, f.clone()).unwrap();
    let profile = id(saved.profile_id.as_deref().unwrap()).unwrap();
    drop(first);

    let mut restarted = registry(directory.path(), None);
    let draft = open(&mut restarted, Some(profile));
    let stale = open(&mut restarted, Some(profile));
    assert!(
        !restarted
            .view(draft, f.clone())
            .unwrap()
            .credential_attached
    );
    let fresh = fixture_secret();
    let attached = restarted
        .accept_entry(draft, f.clone(), choice(ProfileStorage::Session, &fresh))
        .unwrap();
    assert_eq!(attached.revision, saved.revision);
    assert!(
        attached.credential_attached
            && !attached.credential_pending
            && !attached.credential_session_override
    );
    assert_material(&restarted, stale, &f, true, &fresh);
    assert!(restarted.credential_target(stale, &f).unwrap().replacing);
    let mut other = f.clone();
    other.database = "other_database".into();
    assert_material(&restarted, draft, &other, false, &fresh);
    let replacement = fixture_secret();
    let rotated = restarted
        .accept_entry(
            draft,
            f.clone(),
            choice(ProfileStorage::Session, &replacement),
        )
        .unwrap();
    assert_eq!(rotated.revision, saved.revision + 1);
    assert!(restarted.material(stale, &f, true).is_err());
    assert_material(&restarted, draft, &f, true, &replacement);
    drop(restarted);
    assert!(
        registry(directory.path(), None)
            .saved_material((profile, rotated.revision))
            .unwrap()
            .secret
            .is_none()
    );
}

#[test]
fn a_session_override_survives_a_label_edit_and_reopen_restores_the_durable_reference() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let f = fields(ProfileStorage::Native);
    // The portable test never contacts the OS vault. The opt-in native test
    // below also checks the bytes behind a real durable item on reopen.
    let reference: CredentialRef = format!("native:{}", Uuid::new_v4()).parse().unwrap();
    let profile = r
        .store
        .save(None, f.clone(), Some(reference))
        .unwrap()
        .profile;
    let draft = open(&mut r, Some(profile.id));
    let temporary = fixture_secret();
    let applied = r
        .accept_entry(
            draft,
            f.clone(),
            choice(ProfileStorage::Session, &temporary),
        )
        .unwrap();
    assert!(applied.credential_session_override && !applied.credential_pending);
    assert_eq!(applied.fields.storage, ProfileStorage::Native);
    assert_eq!(applied.revision, profile.revision);
    assert_material(&r, draft, &f, true, &temporary);
    assert_eq!(r.store.get(profile.id).unwrap().credential, Some(reference));
    r.discard(draft).unwrap();
    let next = open(&mut r, Some(profile.id));
    assert_material(&r, next, &f, true, &temporary);
    let mut renamed = f.clone();
    renamed.name = "New display label".into();
    let edited = r.save(next, renamed.clone()).unwrap();
    assert!(edited.credential_session_override);
    assert_material(&r, next, &renamed, true, &temporary);
    let before = r.store.get(profile.id).unwrap().revision;
    let other_draft = open(&mut r, Some(profile.id));
    let mut pending_label = renamed.clone();
    pending_label.name = "Edited before choosing a temporary credential".into();
    let replacement = fixture_secret();
    let staged = r
        .accept_entry(
            next,
            pending_label.clone(),
            choice(ProfileStorage::Session, &replacement),
        )
        .unwrap();
    assert!(staged.credential_pending && staged.credential_session_override);
    assert_eq!(staged.fields.storage, ProfileStorage::Native);
    assert_material(&r, next, &pending_label, false, &replacement);
    assert!(r.material(next, &pending_label, true).is_err());
    assert_material(&r, other_draft, &renamed, true, &temporary);
    assert_eq!(r.store.get(profile.id).unwrap().revision, before);
    let committed = r.save(next, pending_label.clone()).unwrap();
    assert!(committed.credential_session_override && !committed.credential_pending);
    assert_eq!(committed.revision, before + 1);
    assert_material(&r, next, &pending_label, true, &replacement);
    assert!(r.material(other_draft, &renamed, true).is_err());
    drop(r);
    let mut reopened = registry(directory.path(), None);
    let restarted = open(&mut reopened, Some(profile.id));
    let view = reopened.view(restarted, pending_label).unwrap();
    assert!(view.credential_attached && !view.credential_session_override);
    assert_eq!(
        reopened.store.get(profile.id).unwrap().credential,
        Some(reference)
    );
    assert!(
        reopened
            .store
            .pending_native_cleanup(10)
            .unwrap()
            .is_empty()
    );
}

// Set the exact state left when an OS write or a SQLite acknowledgement was
// lost. This uses only the broker's private records, with no production hooks.
fn attach_uncertain(
    r: &mut Registry,
    draft: Uuid,
    entered: &ProfileFields,
    saving: &ProfileFields,
    bytes: &[u8],
    reservation: NativeReservation,
) {
    let draft = r.drafts.get_mut(&draft).unwrap();
    draft.pending = Some((entered.clone(), SecretValue::new(bytes.to_vec())));
    draft.unconfirmed = Some(Unconfirmed {
        fields: saving.clone(),
        reservation,
    });
}

#[test]
fn lost_adoption_acknowledgement_recovers_the_exact_saved_fields_without_another_write() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let entered = fields(ProfileStorage::Native);
    let mut saving = entered.clone();
    saving.name = "Renamed before Save".into();
    for existing in [false, true] {
        let base = existing.then(|| r.store.save(None, entered.clone(), None).unwrap().profile);
        let expected = base.as_ref().map(|p| (p.id, p.revision));
        let draft = open(&mut r, base.as_ref().map(|p| p.id));
        let reservation = r.store.reserve_native().unwrap();
        let reference = reservation.reference();
        let committed = r
            .store
            .save_reserved(expected, saving.clone(), &reservation)
            .unwrap()
            .profile;
        attach_uncertain(
            &mut r,
            draft,
            &entered,
            &saving,
            &fixture_secret(),
            reservation,
        );
        assert!(
            r.view(draft, saving.clone())
                .unwrap()
                .credential_outcome_unconfirmed
        );
        assert!(r.material(draft, &saving, false).is_err());
        assert!(r.save(draft, saving.clone()).is_err());
        let rows = r.store.list(None, 100).unwrap().len();
        let verified = r.reconcile(draft, saving.clone()).unwrap();
        assert!(!verified.credential_outcome_unconfirmed && !verified.credential_pending);
        assert_eq!(verified.fields, saving);
        assert_eq!(verified.profile_id, Some(committed.id.to_string()));
        assert_eq!(verified.revision, committed.revision);
        assert_eq!(r.store.list(None, 100).unwrap().len(), rows);
        assert_eq!(
            r.store.get(committed.id).unwrap().credential,
            Some(reference)
        );
    }
}

#[test]
fn mongo_lost_save_reply_reconciles_the_selected_ca_reference_and_revision_together() {
    let directory = tempfile::tempdir().unwrap();
    let mut registry = registry(directory.path(), None);
    let draft = id(&registry
        .open_engine(None, Some(ProfileEngine::Mongodb))
        .unwrap()
        .draft_id)
    .unwrap();
    let mut fields = fields(ProfileStorage::Native);
    fields.mongo = Some(Default::default());
    let selected = SelectedCa::from_bytes("test.pem", TEST_CA.to_vec()).unwrap();
    let fields = registry
        .select_ca(draft, fields, selected.clone())
        .unwrap()
        .fields;
    let reservation = registry.store.reserve_native().unwrap();
    let reference = reservation.reference();
    let saved = registry
        .store
        .save_reserved_with_ca(None, fields.clone(), &reservation, Some(&selected))
        .unwrap()
        .profile;
    attach_uncertain(
        &mut registry,
        draft,
        &fields,
        &fields,
        &fixture_secret(),
        reservation,
    );
    let mut altered = fields.clone();
    altered.mongo.as_mut().unwrap().ca = None;
    assert!(registry.reconcile(draft, altered).is_err());
    assert!(registry.can_select_ca(draft, &fields).is_err());
    let receipt = registry.reconcile(draft, fields).unwrap();
    assert_eq!(receipt.profile_id, Some(saved.id.to_string()));
    assert_eq!(receipt.revision, saved.revision);
    assert!(!receipt.credential_outcome_unconfirmed);
    assert_eq!(
        registry
            .store
            .adopted_native(reference)
            .unwrap()
            .unwrap()
            .id,
        saved.id
    );
    assert_eq!(
        registry
            .store
            .selected_ca((saved.id, saved.revision))
            .unwrap()
            .unwrap()
            .bytes(),
        TEST_CA
    );
}

#[test]
fn reconciliation_does_not_claim_a_newer_saved_revision_or_change_its_item() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let f = fields(ProfileStorage::Native);
    let draft = open(&mut r, None);
    let reservation = r.store.reserve_native().unwrap();
    let ref_id = reservation.reference();
    let acknowledged_elsewhere = r
        .store
        .save_reserved(None, f.clone(), &reservation)
        .unwrap()
        .profile;
    attach_uncertain(&mut r, draft, &f, &f, &fixture_secret(), reservation);
    let mut changed = f.clone();
    changed.name = "Another writer".into();
    let newer = r
        .store
        .save(Some((acknowledged_elsewhere.id, 1)), changed.clone(), None)
        .unwrap()
        .profile;
    assert!(r.reconcile(draft, f).is_err());
    assert_eq!(r.store.get(newer.id).unwrap().fields, changed);
    assert_eq!(r.store.adopted_native(ref_id).unwrap().unwrap().revision, 2);
    assert!(r.store.pending_native_cleanup(10).unwrap().is_empty());
}

#[test]
fn inconclusive_native_lookup_keeps_the_exact_reservation_and_blocks_further_actions() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), None);
    let f = fields(ProfileStorage::Native);
    let draft = open(&mut r, None);
    let reservation = r.store.reserve_native().unwrap();
    let reference = reservation.reference();
    attach_uncertain(&mut r, draft, &f, &f, &fixture_secret(), reservation);
    assert!(r.reconcile(draft, f.clone()).is_err());
    assert!(r.discard(draft).is_err());
    assert!(
        r.draft(draft)
            .unwrap()
            .unconfirmed
            .as_ref()
            .is_some_and(|write| write.reservation.reference() == reference)
    );
    assert!(r.credential_target(draft, &f).is_err());
    assert!(r.material(draft, &f, false).is_err());
    assert!(r.save(draft, f).is_err());
    assert!(r.store.pending_native_cleanup(10).unwrap().is_empty());
}

struct DisposableItem {
    vault: CredentialVault,
    reference: CredentialRef,
}

impl DisposableItem {
    fn track(reference: CredentialRef) -> Self {
        Self {
            vault: CredentialVault::native().unwrap(),
            reference,
        }
    }

    fn create(reference: CredentialRef, bytes: &[u8]) -> Self {
        let vault = CredentialVault::native().unwrap();
        vault
            .create_at(reference, &SecretValue::new(bytes.to_vec()))
            .unwrap();
        Self { vault, reference }
    }

    fn assert_value(&self, bytes: &[u8]) {
        assert!(self.vault.resolve(self.reference).unwrap().expose() == bytes);
    }
}

impl Drop for DisposableItem {
    fn drop(&mut self) {
        let _ = self.vault.remove(self.reference);
    }
}

#[test]
#[ignore = "creates and removes uniquely generated disposable native credentials"]
fn native_session_override_restores_the_original_device_item_on_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), Some(CredentialVault::native().unwrap()));
    let f = fields(ProfileStorage::Native);
    let original = fixture_secret();
    let temporary = fixture_secret();
    let draft = open(&mut r, None);
    let staged = r
        .accept_entry(draft, f.clone(), choice(ProfileStorage::Native, &original))
        .unwrap();
    assert!(staged.credential_pending && staged.profile_id.is_none());
    assert!(r.store.list(None, 1).unwrap().is_empty());
    let saved = r.save(draft, f.clone()).unwrap();
    let profile = r
        .store
        .get(id(saved.profile_id.as_deref().unwrap()).unwrap())
        .unwrap();
    let item = DisposableItem::track(profile.credential.unwrap());
    assert_eq!(profile.revision, 1);
    assert_material(&r, draft, &f, true, &original);
    r.accept_entry(
        draft,
        f.clone(),
        choice(ProfileStorage::Session, &temporary),
    )
    .unwrap();
    assert_material(&r, draft, &f, true, &temporary);
    r.accept_entry(draft, f.clone(), None).unwrap();
    item.assert_value(&original);
    drop(r);
    let mut fresh = registry(directory.path(), Some(CredentialVault::native().unwrap()));
    let draft = open(&mut fresh, Some(profile.id));
    let prior = open(&mut fresh, Some(profile.id));
    assert_material(&fresh, draft, &f, true, &original);
    assert!(
        !fresh
            .view(draft, f.clone())
            .unwrap()
            .credential_session_override
    );
    let rotated = fixture_secret();
    let updated = fresh
        .accept_entry(draft, f.clone(), choice(ProfileStorage::Native, &rotated))
        .unwrap();
    let replacement =
        DisposableItem::track(fresh.store.get(profile.id).unwrap().credential.unwrap());
    assert_eq!(updated.revision, 2);
    assert_ne!(replacement.reference, item.reference);
    replacement.assert_value(&rotated);
    assert!(matches!(
        item.vault.resolve(item.reference),
        Err(VaultError::Missing)
    ));
    assert!(
        fresh
            .accept_entry(prior, f.clone(), choice(ProfileStorage::Native, &original))
            .is_err()
    );
    assert_material(&fresh, draft, &f, true, &rotated);
    assert!(fresh.store.pending_native_cleanup(10).unwrap().is_empty());
}

#[test]
#[ignore = "checks exact generated native items, with disposable cleanup"]
fn native_reconciliation_distinguishes_matching_missing_and_mismatched_items() {
    let directory = tempfile::tempdir().unwrap();
    let mut r = registry(directory.path(), Some(CredentialVault::native().unwrap()));
    let entered = fields(ProfileStorage::Native);
    let mut saving = entered.clone();
    saving.name = "Saved label".into();
    let expected = fixture_secret();
    let draft = open(&mut r, None);
    let reservation = r.store.reserve_native().unwrap();
    let matching = DisposableItem::create(reservation.reference(), &expected);
    attach_uncertain(&mut r, draft, &entered, &saving, &expected, reservation);
    assert!(r.reconcile(draft, entered.clone()).is_err());
    assert!(
        r.view(draft, saving.clone())
            .unwrap()
            .credential_outcome_unconfirmed
    );
    let restored = r.reconcile(draft, saving.clone()).unwrap();
    assert_eq!(restored.fields, saving);
    assert_eq!(restored.revision, 1);
    assert!(!restored.credential_outcome_unconfirmed && !restored.credential_pending);
    assert_material(&r, draft, &saving, true, &expected);
    matching.assert_value(&expected);

    let missing = open(&mut r, None);
    let reservation = r.store.reserve_native().unwrap();
    let absent = reservation.reference();
    attach_uncertain(&mut r, missing, &entered, &entered, &expected, reservation);
    let checked = r.reconcile(missing, entered.clone()).unwrap();
    assert!(!checked.credential_outcome_unconfirmed && checked.credential_pending);
    assert!(checked.profile_id.is_none());
    assert!(matches!(
        r.native.as_ref().unwrap().resolve(absent),
        Err(VaultError::Missing)
    ));
    r.discard(missing).unwrap();

    for discard_first in [false, true] {
        let mismatch = open(&mut r, None);
        let reservation = r.store.reserve_native().unwrap();
        let actual = fixture_secret();
        let external = DisposableItem::create(reservation.reference(), &actual);
        attach_uncertain(&mut r, mismatch, &entered, &entered, &expected, reservation);
        if !discard_first {
            let checked = r.reconcile(mismatch, entered.clone()).unwrap();
            assert!(!checked.credential_outcome_unconfirmed && !checked.credential_attached);
            assert!(checked.profile_id.is_none());
        }
        r.discard(mismatch).unwrap();
        external.assert_value(&actual);
        assert!(
            r.store
                .adopted_native(external.reference)
                .unwrap()
                .is_none()
        );
        assert!(r.store.pending_native_cleanup(10).unwrap().is_empty());
    }
    assert_eq!(r.store.list(None, 10).unwrap().len(), 1);
}
