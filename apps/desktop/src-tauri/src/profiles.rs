use crate::native_entry::{EntryChoice, EntryContext};
use crate::profile_network::Material;
use crate::workspaces::Workspace;
use datastratum_core::{
    KeyProfileEngine, KeyProfileSettings, ProfileDraft, ProfileEngine, ProfileEnvironment,
    ProfileFields, ProfileStorage, ProfileSummary,
};
use datastratum_credentials::{CredentialRef, CredentialVault, SecretValue, VaultError};
use datastratum_profiles::{
    NativeReservation, ProfileStore, SavedProfile, SelectedCa, StoredProfile, fingerprint,
    same_credential_target, validate, validate_transport,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

#[cfg(test)]
mod credential_tests;

#[derive(Clone)]
pub struct Profiles {
    directory: PathBuf,
    state: Arc<Mutex<Option<Registry>>>,
    login_workspace: Option<Weak<Workspace>>,
    lease_only: bool,
    pub actions: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    fixture_ca: Option<Arc<[u8]>>,
}

pub struct Registry {
    store: ProfileStore,
    native: Option<CredentialVault>,
    session: CredentialVault,
    drafts: HashMap<Uuid, Draft>,
    overrides: HashMap<Uuid, (u32, SecretValue)>,
    login: Option<Arc<ServerLogin>>,
    lease_only: bool,
}

/// An authenticated server workspace owns this lease. The profile worker may
/// borrow it while opening a session for that workspace's exact profile revision.
pub(crate) struct ServerLogin {
    pub(crate) owner: (Uuid, u32),
    fields: ProfileFields,
    pinned: Option<String>,
    secret: SecretValue,
}

impl ServerLogin {
    pub(crate) fn capture(owner: (Uuid, u32), material: &Material) -> Option<Arc<Self>> {
        let secret = material.secret.as_ref()?;
        Some(Arc::new(Self {
            owner,
            fields: material.fields.clone(),
            pinned: material.pinned.clone(),
            secret: SecretValue::new(secret.expose().to_vec()),
        }))
    }
}

struct Draft {
    window_owner: String,
    engine: ProfileEngine,
    selected_ca: Option<SelectedCa>,
    base: Option<StoredProfile>,
    /// A reopened session-only profile can regain its expired in-memory credential.
    reattach_session_at: Option<u32>,
    pending: Option<(ProfileFields, SecretValue)>,
    pending_override: bool,
    unconfirmed: Option<Unconfirmed>,
}

struct Unconfirmed {
    reservation: NativeReservation,
    fields: ProfileFields,
}

impl Draft {
    fn check_settings(&self, fields: &ProfileFields) -> Result<(), String> {
        validate_transport(fields).map_err(|e| e.to_string())?;
        if self.engine != fields.engine() {
            return Err("This draft belongs to another database engine.".into());
        }
        if let Some(requested) = fields.ca() {
            let original = self.base.as_ref().and_then(|p| p.fields.ca());
            if self.selected_ca.as_ref().map(SelectedCa::identity) != Some(requested)
                && original != Some(requested)
            {
                return Err(datastratum_profiles::Error::CaMismatch.to_string());
            }
        }
        Ok(())
    }
    fn staged(&self, fields: &ProfileFields) -> Option<&SecretValue> {
        self.pending
            .as_ref()
            .filter(|(bound, _)| same_credential_target(bound, fields))
            .map(|(_, secret)| secret)
    }
    fn reference(&self, fields: &ProfileFields) -> Option<CredentialRef> {
        self.base
            .as_ref()
            .filter(|p| same_credential_target(&p.fields, fields))
            .and_then(|p| p.credential)
    }
}

impl Profiles {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            state: Arc::new(Mutex::new(None)),
            login_workspace: None,
            lease_only: false,
            actions: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(test)]
            fixture_ca: None,
        }
    }
    #[cfg(test)]
    pub(crate) fn with_fixture_ca(directory: PathBuf, ca: Vec<u8>) -> Self {
        Self {
            fixture_ca: Some(Arc::from(ca)),
            ..Self::new(directory)
        }
    }
    #[cfg(test)]
    pub(crate) fn fixture_ca(&self) -> Option<&[u8]> {
        self.fixture_ca.as_deref()
    }
    pub fn directory(&self) -> PathBuf {
        self.directory.clone()
    }
    /// Recheck a live saved connection immediately before a native worker publishes its result.
    pub(crate) fn check_open_revision(&self, owner: (Uuid, u32)) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "The native profile service stopped.")?;
        state
            .as_ref()
            .ok_or("This saved connection is no longer available.")?
            .check_revision(owner)
    }

    pub(crate) fn with_workspace_profile<T>(
        &self,
        owner: Uuid,
        action: impl FnOnce(u32, ProfileFields) -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "The native profile service stopped.")?;
        let registry = state.as_ref().ok_or("The profile is unavailable.")?;
        let saved = registry
            .store
            .get(owner)
            .map_err(|error| error.to_string())?;
        action(saved.revision, saved.fields)
    }

    pub(crate) fn check_migration_profile(
        &self,
        owner: (Uuid, u32),
        authority: &str,
    ) -> Result<(), String> {
        self.with_migration_profile(owner, authority, || ())
    }

    pub(crate) fn with_migration_profile<T>(
        &self,
        owner: (Uuid, u32),
        authority: &str,
        action: impl FnOnce() -> T,
    ) -> Result<T, String> {
        self.with_profile_authorities(&[(owner, authority)], action)
    }

    /// Publish under one lock even when two capabilities reference the same saved profile.
    pub(crate) fn with_profile_authorities<T>(
        &self,
        bindings: &[((Uuid, u32), &str)],
        action: impl FnOnce() -> T,
    ) -> Result<T, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "The native profile service stopped.")?;
        let registry = state.as_ref().ok_or("The profile is unavailable.")?;
        for &((owner, expected_revision), expected_identity) in bindings {
            let (revision, _, _, identity) = registry.migration_profile(owner)?;
            if revision != expected_revision || identity != expected_identity {
                return Err("The verified profile changed.".into());
            }
        }
        Ok(action())
    }

    /// This native handle may use only the login established by its own
    /// server workspace. Independent background and window opens use the base handle.
    pub(crate) fn with_login_from(&self, workspace: &Arc<Workspace>) -> Self {
        Self {
            login_workspace: Some(Arc::downgrade(workspace)),
            ..self.clone()
        }
    }

    /// A remembered assistant may only borrow an established workspace login.
    /// A lost lease must never silently turn into a fresh vault lookup.
    pub(crate) fn require_established_login(&mut self) {
        self.lease_only = true;
    }

    pub async fn run<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Registry) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let state = self.state.clone();
        let directory = self.directory.clone();
        let login_workspace = self.login_workspace.clone();
        let lease_only = self.lease_only;
        tokio::task::spawn_blocking(move || {
            let mut state = state
                .lock()
                .map_err(|_| "The native profile service stopped.")?;
            if state.is_none() {
                let mut create = std::fs::DirBuilder::new();
                create.recursive(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    create.mode(0o700);
                }
                create
                    .create(&directory)
                    .map_err(|_| "Could not open the private profile directory.")?;
                let mut registry = Registry {
                    store: ProfileStore::open(&directory.join("profiles.sqlite"))
                        .map_err(|e| e.to_string())?,
                    native: CredentialVault::open_accessible_native(),
                    session: CredentialVault::session_only(),
                    drafts: HashMap::new(),
                    overrides: HashMap::new(),
                    login: None,
                    lease_only: false,
                };
                registry.cleanup();
                *state = Some(registry);
            }
            let registry = state.as_mut().expect("profile service initialized");
            registry.login = login_workspace
                .and_then(|workspace| workspace.upgrade())
                .and_then(|workspace| workspace.server_login());
            registry.lease_only = lease_only;
            let result = action(registry);
            registry.login = None;
            registry.lease_only = false;
            result
        })
        .await
        .map_err(|_| "The native profile worker stopped.")?
    }
}

pub fn id(value: &str) -> Result<Uuid, String> {
    Uuid::parse_str(value).map_err(|_| "Invalid local profile or draft identifier.".into())
}

fn initial_fields(engine: ProfileEngine) -> ProfileFields {
    let (port, database, key_engine) = match engine {
        ProfileEngine::Postgresql => (5432, "", None),
        ProfileEngine::Mysql | ProfileEngine::Mariadb => (3306, "", None),
        ProfileEngine::Sqlserver => (1433, "", None),
        ProfileEngine::Mongodb => (27017, "", None),
        ProfileEngine::Redis => (6379, "0", Some(KeyProfileEngine::Redis)),
        ProfileEngine::Valkey => (6379, "0", Some(KeyProfileEngine::Valkey)),
    };
    ProfileFields {
        name: String::new(),
        environment: ProfileEnvironment::Development,
        host: String::new(),
        port,
        database: database.into(),
        username: String::new(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: Some(datastratum_core::ProfileAuthentication::Password),
        credential_scope: None,
        ssh: None,
        mongo: (engine == ProfileEngine::Mongodb).then(Default::default),
        mysql: match engine {
            ProfileEngine::Mysql => Some(datastratum_core::MysqlProfileEngine::Mysql),
            ProfileEngine::Mariadb => Some(datastratum_core::MysqlProfileEngine::Mariadb),
            _ => None,
        }
        .map(|engine| datastratum_core::MysqlProfileSettings { engine, ca: None }),
        sqlserver: (engine == ProfileEngine::Sqlserver).then(Default::default),
        key: key_engine.map(|engine| KeyProfileSettings { engine, ca: None }),
    }
}

impl Registry {
    pub fn refresh_storage(&mut self) {
        self.native = CredentialVault::open_accessible_native();
    }
    fn cleanup(&mut self) {
        if let Some(vault) = &self.native
            && let Ok(pending) = self.store.pending_native_cleanup(32)
        {
            for reference in pending {
                if vault.remove(reference).is_ok() {
                    let _ = self.store.mark_native_removed(reference);
                }
            }
        }
    }
    fn draft(&self, id: Uuid) -> Result<&Draft, String> {
        self.drafts
            .get(&id)
            .ok_or_else(|| "The profile draft has closed.".into())
    }

    pub(crate) fn require_window_draft(&self, id: Uuid, window_owner: &str) -> Result<(), String> {
        if self.draft(id)?.window_owner != window_owner {
            return Err("The profile draft has closed.".into());
        }
        Ok(())
    }

    pub(crate) fn discard_window(&mut self, window_owner: &str) {
        let owned = self
            .drafts
            .iter()
            .filter(|(_, draft)| draft.window_owner == window_owner)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in owned {
            // Preserve any unresolved credential reservation for reconciliation.
            let _ = self.discard(id);
        }
    }
    fn vault(&self, storage: ProfileStorage) -> Result<&CredentialVault, String> {
        match storage {
            ProfileStorage::Native => self.native.as_ref().ok_or_else(|| {
                "The system credential store is unavailable. Choose session-only storage explicitly.".into()
            }),
            ProfileStorage::Session => Ok(&self.session),
        }
    }
    pub fn summary(&self, after: Option<Uuid>) -> Result<Vec<ProfileSummary>, String> {
        Ok(self
            .store
            .list(after, 100)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|p| ProfileSummary {
                id: p.id.to_string(),
                revision: p.revision,
                fields: p.fields,
                credential_attached: p.credential.is_some()
                    || self
                        .overrides
                        .get(&p.id)
                        .is_some_and(|(r, _)| *r == p.revision),
            })
            .collect())
    }

    fn check_confirmed(&self, profile: Uuid) -> Result<(), String> {
        if self.drafts.values().any(|draft| {
            draft.base.as_ref().is_some_and(|base| base.id == profile)
                && draft.unconfirmed.is_some()
        }) {
            return Err(
                "Check the previous credential operation in Edit profile before continuing.".into(),
            );
        }
        Ok(())
    }

    pub(crate) fn rename(&mut self, owner: (Uuid, u32), name: String) -> Result<(), String> {
        self.check_confirmed(owner.0)?;
        let mut fields = self.store.get(owner.0).map_err(|e| e.to_string())?.fields;
        fields.name = name;
        let saved = self
            .store
            .save(Some(owner), fields, None)
            .map_err(|e| e.to_string())?;
        if let Some((revision, _)) = self.overrides.get_mut(&owner.0)
            && *revision == owner.1
        {
            *revision = saved.profile.revision;
        }
        Ok(())
    }

    /// True means the detached native credential still needs OS cleanup.
    pub(crate) fn remove(&mut self, owner: (Uuid, u32)) -> Result<bool, String> {
        self.check_confirmed(owner.0)?;
        let retired = self.store.remove(owner).map_err(|e| e.to_string())?;
        self.overrides.remove(&owner.0);
        self.drafts
            .retain(|_, draft| draft.base.as_ref().is_none_or(|base| base.id != owner.0));
        if self.native.is_none()
            && retired.is_some_and(|reference| {
                reference.storage() == datastratum_credentials::CredentialStorage::Native
            })
        {
            self.refresh_storage();
        }
        Ok(self.retire_credential(retired))
    }

    pub(crate) fn material_to_connect(&mut self, owner: (Uuid, u32)) -> Result<Material, String> {
        self.check_confirmed(owner.0)?;
        self.refresh_storage();
        self.saved_material(owner)
    }

    fn retire_credential(&mut self, reference: Option<CredentialRef>) -> bool {
        let Some(reference) = reference else {
            return false;
        };
        match reference.storage() {
            datastratum_credentials::CredentialStorage::SessionOnly => {
                let _ = self.session.remove(reference);
                false
            }
            datastratum_credentials::CredentialStorage::Native => {
                !self
                    .native
                    .as_ref()
                    .is_some_and(|vault| vault.remove(reference).is_ok())
                    || self.store.mark_native_removed(reference).is_err()
            }
        }
    }
    #[cfg(test)]
    pub fn open(&mut self, profile: Option<Uuid>) -> Result<ProfileDraft, String> {
        self.open_engine(profile, None)
    }

    #[cfg(test)]
    pub fn open_engine(
        &mut self,
        profile: Option<Uuid>,
        engine: Option<ProfileEngine>,
    ) -> Result<ProfileDraft, String> {
        self.open_engine_for(crate::workspaces::MAIN_WINDOW, profile, engine)
    }

    pub(crate) fn open_engine_for(
        &mut self,
        window_owner: &str,
        profile: Option<Uuid>,
        engine: Option<ProfileEngine>,
    ) -> Result<ProfileDraft, String> {
        if self
            .drafts
            .values()
            .filter(|draft| draft.window_owner == window_owner)
            .count()
            >= 8
        {
            return Err("Close an existing profile draft first.".into());
        }
        let base = profile
            .map(|id| self.store.get(id))
            .transpose()
            .map_err(|e| e.to_string())?;
        if let (Some(base), Some(engine)) = (&base, engine)
            && base.fields.engine() != engine
        {
            return Err("This saved profile belongs to another database engine.".into());
        }
        if let Some(p) = &base
            && self
                .overrides
                .get(&p.id)
                .is_some_and(|(r, _)| *r != p.revision)
        {
            self.overrides.remove(&p.id);
        }
        let fields = base
            .as_ref()
            .map(|p| p.fields.clone())
            .unwrap_or_else(|| initial_fields(engine.unwrap_or(ProfileEngine::Postgresql)));
        let reattach_session_at = base
            .as_ref()
            .filter(|p| p.fields.storage == ProfileStorage::Session && p.credential.is_none())
            .map(|p| p.revision);
        let id = Uuid::new_v4();
        self.drafts.insert(
            id,
            Draft {
                window_owner: window_owner.into(),
                engine: fields.engine(),
                selected_ca: None,
                base,
                reattach_session_at,
                pending: None,
                pending_override: false,
                unconfirmed: None,
            },
        );
        self.view(id, fields)
    }
    fn session_override(&self, draft: &Draft, fields: &ProfileFields) -> Option<&SecretValue> {
        let base = draft
            .base
            .as_ref()
            .filter(|p| same_credential_target(&p.fields, fields))?;
        self.overrides
            .get(&base.id)
            .filter(|(r, _)| *r == base.revision)
            .map(|(_, s)| s)
    }
    pub fn view(&self, id: Uuid, fields: ProfileFields) -> Result<ProfileDraft, String> {
        let draft = self.draft(id)?;
        draft.check_settings(&fields)?;
        let credential_pending = draft.staged(&fields).is_some();
        let session_attached = self.session_override(draft, &fields).is_some();
        let credential_session_override = if credential_pending {
            draft.pending_override
        } else {
            fields.storage == ProfileStorage::Native && session_attached
        };
        let pinned = self
            .pinned(&fields)?
            .map(|key| fingerprint(&key))
            .transpose()
            .map_err(|e| e.to_string())?;
        Ok(ProfileDraft {
            draft_id: id.to_string(),
            profile_id: draft.base.as_ref().map(|p| p.id.to_string()),
            revision: draft.base.as_ref().map_or(0, |p| p.revision),
            credential_attached: credential_pending
                || session_attached
                || draft.reference(&fields).is_some(),
            vault_available: self.native.is_some(),
            credential_pending,
            credential_session_override,
            credential_outcome_unconfirmed: draft.unconfirmed.is_some(),
            pinned_fingerprint: pinned,
            fields,
        })
    }
    pub fn current_profile_id(&self, draft: Uuid) -> Result<Option<Uuid>, String> {
        let base = self.draft(draft)?.base.as_ref();
        if let Some(profile) = base {
            self.check_revision((profile.id, profile.revision))?;
        }
        Ok(base.map(|profile| profile.id))
    }
    pub fn current_revision(&self, owner: (Uuid, u32)) -> Result<bool, String> {
        match self.store.get(owner.0) {
            Ok(p) => Ok(p.revision == owner.1),
            Err(datastratum_profiles::Error::NotFound) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
    pub fn check_revision(&self, owner: (Uuid, u32)) -> Result<(), String> {
        if !self.current_revision(owner)? {
            return Err("This profile changed. Reopen it before continuing.".into());
        }
        Ok(())
    }
    pub fn discard(&mut self, id: Uuid) -> Result<(), String> {
        if let Some(draft) = self.drafts.get(&id)
            && let Some(write) = &draft.unconfirmed
        {
            let reference = write.reservation.reference();
            if self
                .store
                .adopted_native(reference)
                .map_err(|e| e.to_string())?
                .is_none()
            {
                let expected = draft
                    .staged(&write.fields)
                    .ok_or("The credential draft has closed.")?;
                match self.vault(ProfileStorage::Native)?.resolve(reference) {
                    Ok(actual) if actual.expose() == expected.expose() => {}
                    Ok(_) | Err(VaultError::Missing) => {
                        match self.store.discard_unwritten(&write.reservation) {
                            Ok(()) | Err(datastratum_profiles::Error::NotFound) => {}
                            Err(e) => return Err(e.to_string()),
                        }
                    }
                    Err(_) => return Err("The credential outcome is still unconfirmed. Check its status when storage is available.".into()),
                }
            }
        }
        let uncertain = self
            .drafts
            .remove(&id)
            .is_some_and(|d| d.unconfirmed.is_some());
        if uncertain {
            self.cleanup();
        }
        Ok(())
    }
    pub(crate) fn discard_for(&mut self, id: Uuid, window_owner: &str) -> Result<(), String> {
        if self.drafts.contains_key(&id) {
            self.require_window_draft(id, window_owner)?;
        }
        self.discard(id)
    }
    pub fn pinned(&self, fields: &ProfileFields) -> Result<Option<String>, String> {
        match &fields.ssh {
            None => Ok(None),
            Some(s) => self
                .store
                .pinned_key(&s.host, s.port)
                .map_err(|e| e.to_string()),
        }
    }
    pub fn install_pin(
        &mut self,
        draft: Uuid,
        fields: &ProfileFields,
        key: &str,
        expected: &str,
    ) -> Result<(), String> {
        self.can_pin(draft, fields)?;
        let ssh = fields.ssh.as_ref().ok_or("Select a bastion first.")?;
        self.store
            .compare_install_key(&ssh.host, ssh.port, key, expected)
            .map_err(|e| e.to_string())
    }
    pub fn can_pin(&self, draft: Uuid, fields: &ProfileFields) -> Result<(), String> {
        self.current_profile_id(draft)?;
        self.draft(draft)?.check_settings(fields)?;
        validate(fields).map_err(|e| e.to_string())?;
        if fields.ssh.is_none() {
            return Err("Select a bastion first.".into());
        }
        Ok(())
    }
    pub fn credential_target(
        &self,
        draft: Uuid,
        fields: &ProfileFields,
    ) -> Result<EntryContext, String> {
        validate(fields).map_err(|e| e.to_string())?;
        if !fields.uses_password() {
            return Err("This profile does not use a password.".into());
        }
        let draft = self.draft(draft)?;
        self.resolve_ca(draft, fields)?;
        if draft.unconfirmed.is_some() {
            return Err("Check the previous credential operation before continuing.".into());
        }
        if let Some(base) = &draft.base {
            self.check_revision((base.id, base.revision))?;
        }
        Ok(EntryContext {
            replacing: draft.staged(fields).is_some()
                || draft.reference(fields).is_some()
                || self.session_override(draft, fields).is_some(),
            saved: draft.base.as_ref().is_some_and(|p| p.fields == *fields)
                && draft.pending.is_none(),
            native_available: self.native.is_some(),
        })
    }
    pub fn accept_entry(
        &mut self,
        id: Uuid,
        mut fields: ProfileFields,
        choice: Option<EntryChoice>,
    ) -> Result<ProfileDraft, String> {
        let context = self.credential_target(id, &fields)?;
        let Some(choice) = choice else {
            return self.view(id, fields);
        };
        if choice.secret.expose().is_empty() {
            return Err("Enter a database credential.".into());
        }
        if choice.storage == ProfileStorage::Native && self.native.is_none() {
            self.refresh_storage();
            self.vault(ProfileStorage::Native)?;
        }
        let temporary_override = choice.storage == ProfileStorage::Session
            && fields.storage == ProfileStorage::Native
            && self
                .draft(id)?
                .base
                .as_ref()
                .is_some_and(|p| same_credential_target(&p.fields, &fields));
        if context.saved {
            let draft = self.draft(id)?;
            let base = draft.base.as_ref().expect("saved profile");
            let reattaching = choice.storage == ProfileStorage::Session
                && !context.replacing
                && draft.reattach_session_at == Some(base.revision);
            if temporary_override || reattaching {
                self.overrides
                    .insert(base.id, (base.revision, choice.secret));
                return self.view(id, fields);
            }
        }
        if !temporary_override {
            fields.storage = choice.storage;
        }
        let draft = self.drafts.get_mut(&id).expect("validated draft");
        draft.pending = Some((fields.clone(), choice.secret));
        draft.pending_override = temporary_override;
        if context.saved {
            self.save(id, fields)
        } else {
            self.view(id, fields)
        }
    }
    pub fn material(
        &self,
        draft: Uuid,
        fields: &ProfileFields,
        saved_only: bool,
    ) -> Result<(Material, Option<(Uuid, u32)>), String> {
        validate(fields).map_err(|e| e.to_string())?;
        let draft = self.draft(draft)?;
        let ca = self.resolve_ca(draft, fields)?;
        if draft.unconfirmed.is_some() {
            return Err("Check the previous credential operation before connecting.".into());
        }
        let owner = draft.base.as_ref().map(|p| (p.id, p.revision));
        if let Some((id, revision)) = owner {
            self.check_revision((id, revision))?;
        }
        if saved_only
            && (draft.base.as_ref().is_none_or(|p| p.fields != *fields) || draft.pending.is_some())
        {
            return Err("Save this profile before connecting.".into());
        }
        let staged = draft
            .staged(fields)
            .or_else(|| self.session_override(draft, fields));
        Ok((
            self.resolve_material(fields, staged, draft.reference(fields), ca.as_ref())?,
            owner,
        ))
    }

    // A recovery read may follow a display-name change. Hash every other
    // saved setting, the host-key pin and credential reference. No secret bytes
    // enter the receipt. The normal execution path still requires exact revision.
    pub(crate) fn migration_profile(
        &self,
        id: Uuid,
    ) -> Result<(u32, ProfileFields, Option<String>, String), String> {
        use sha2::{Digest, Sha256};
        let saved = self.store.get(id).map_err(|e| e.to_string())?;
        let mut settings = saved.fields.clone();
        settings.name.clear();
        let pin = self.pinned(&settings)?;
        // Session references deliberately expire with the process. Recovery
        // reauthenticates and PostgreSQL confirms the original database role.
        let credential = saved
            .credential
            .filter(|r| r.storage() == datastratum_credentials::CredentialStorage::Native)
            .map(|r| r.to_string());
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &(settings, &pin, credential))
            .map_err(|e| e.to_string())?;
        Ok((
            saved.revision,
            saved.fields,
            pin,
            format!("{:x}", hash.finalize()),
        ))
    }

    pub fn saved_material(&self, owner: (Uuid, u32)) -> Result<Material, String> {
        self.saved_material_for_target(owner, None)
    }

    pub fn saved_material_for_database(
        &self,
        owner: (Uuid, u32),
        database: &str,
    ) -> Result<Material, String> {
        if database.is_empty() {
            return Err("Select a database before opening a session.".into());
        }
        self.saved_material_for_target(owner, Some(database))
    }

    fn saved_material_for_target(
        &self,
        owner: (Uuid, u32),
        database: Option<&str>,
    ) -> Result<Material, String> {
        let mut saved = self.store.get(owner.0).map_err(|e| e.to_string())?;
        if saved.revision != owner.1 {
            return Err("This profile changed. Reopen it before continuing.".into());
        }
        if let Some(database) = database {
            if saved.fields.uses_password() && saved.fields.mongo.is_some() {
                let source = saved.fields.authentication_database().to_owned();
                if let Some(mongo) = &mut saved.fields.mongo {
                    mongo.auth_database = Some(source);
                }
            }
            saved.fields.database = database.to_owned();
            validate(&saved.fields).map_err(|e| e.to_string())?;
        }
        let login = self.login.as_ref().filter(|login| login.owner == owner);
        if self.lease_only && login.is_none() && saved.fields.uses_password() {
            return Err(
                "Open the original workspace connection before restoring assistant access.".into(),
            );
        }
        if let Some(login) = login
            && (!same_credential_target(&login.fields, &saved.fields)
                || login.pinned != self.pinned(&saved.fields)?)
        {
            return Err("The saved settings no longer match the established server login.".into());
        }
        let temporary = login.map(|login| &login.secret).or_else(|| {
            self.overrides
                .get(&saved.id)
                .filter(|(rev, _)| *rev == saved.revision)
                .map(|(_, value)| value)
        });
        let ca = if let Some(requested) = saved.fields.ca() {
            let ca = self.store.selected_ca(owner).map_err(|e| e.to_string())?;
            if ca.as_ref().map(SelectedCa::identity) != Some(requested) {
                return Err(datastratum_profiles::Error::CaMismatch.to_string());
            }
            ca
        } else {
            None
        };
        self.resolve_material(&saved.fields, temporary, saved.credential, ca.as_ref())
    }

    fn resolve_material(
        &self,
        fields: &ProfileFields,
        staged: Option<&SecretValue>,
        reference: Option<CredentialRef>,
        ca: Option<&SelectedCa>,
    ) -> Result<Material, String> {
        let secret = if !fields.uses_password() {
            None
        } else if let Some(s) = staged {
            Some(SecretValue::new(s.expose().to_vec()))
        } else if let Some(reference) = reference {
            Some(
                self.vault(fields.storage)?
                    .resolve(reference)
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        Ok(Material {
            fields: fields.clone(),
            secret,
            pinned: self.pinned(fields)?,
            ca: ca.map(|selected| selected.bytes().to_vec()),
        })
    }

    fn resolve_ca(
        &self,
        draft: &Draft,
        fields: &ProfileFields,
    ) -> Result<Option<SelectedCa>, String> {
        draft.check_settings(fields)?;
        let Some(requested) = fields.ca() else {
            return Ok(None);
        };
        if let Some(selected) = draft
            .selected_ca
            .as_ref()
            .filter(|ca| ca.identity() == requested)
        {
            return Ok(Some(selected.clone()));
        }
        let base = draft
            .base
            .as_ref()
            .ok_or_else(|| datastratum_profiles::Error::CaMismatch.to_string())?;
        let current = self
            .store
            .selected_ca((base.id, base.revision))
            .map_err(|e| e.to_string())?;
        if current.as_ref().map(SelectedCa::identity) != Some(requested) {
            return Err(datastratum_profiles::Error::CaMismatch.to_string());
        }
        Ok(current)
    }

    /// Allow certificate selection while a new form is still incomplete.
    pub fn can_select_ca(&self, id: Uuid, fields: &ProfileFields) -> Result<(), String> {
        self.current_profile_id(id)?;
        let draft = self.draft(id)?;
        draft.check_settings(fields)?;
        if draft.engine == ProfileEngine::Postgresql || !fields.uses_tls() {
            return Err("Select a profile using a configurable TLS certificate authority.".into());
        }
        if draft.unconfirmed.is_some() {
            return Err("Check the previous credential operation before changing trust.".into());
        }
        Ok(())
    }

    pub fn select_ca(
        &mut self,
        id: Uuid,
        mut fields: ProfileFields,
        cert: SelectedCa,
    ) -> Result<ProfileDraft, String> {
        self.can_select_ca(id, &fields)?;
        let ca = match (
            &mut fields.mongo,
            &mut fields.key,
            &mut fields.mysql,
            &mut fields.sqlserver,
        ) {
            (None, None, Some(mysql), None) => &mut mysql.ca,
            (Some(mongo), None, None, None) => &mut mongo.ca,
            (None, Some(key), None, None) => &mut key.ca,
            (None, None, None, Some(sqlserver)) => &mut sqlserver.ca,
            _ => return Err("This profile cannot use a selected certificate authority.".into()),
        };
        *ca = Some(cert.identity().clone());
        self.drafts
            .get_mut(&id)
            .expect("validated draft")
            .selected_ca = Some(cert);
        self.view(id, fields)
    }
    pub fn save(&mut self, id: Uuid, fields: ProfileFields) -> Result<ProfileDraft, String> {
        validate(&fields).map_err(|e| e.to_string())?;
        let draft = self.draft(id)?;
        let ca = self.resolve_ca(draft, &fields)?;
        if draft.unconfirmed.is_some() {
            return Err("Check the previous credential operation before saving.".into());
        }
        let expected = draft.base.as_ref().map(|p| (p.id, p.revision));
        if let Some(owner) = expected {
            self.check_revision(owner)?;
        }
        let staged = draft
            .staged(&fields)
            .filter(|_| !draft.pending_override)
            .map(|s| SecretValue::new(s.expose().to_vec()));
        let saved = match (fields.storage, staged) {
            (ProfileStorage::Native, Some(secret)) => {
                self.vault(ProfileStorage::Native)?;
                let reservation = self.store.reserve_native().map_err(|e| e.to_string())?;
                if let Err(error) = self
                    .vault(ProfileStorage::Native)?
                    .create_at(reservation.reference(), &secret)
                {
                    if matches!(error, VaultError::UnconfirmedChange(_)) {
                        self.drafts
                            .get_mut(&id)
                            .expect("validated draft")
                            .unconfirmed = Some(Unconfirmed {
                            reservation,
                            fields: fields.clone(),
                        });
                        return self.view(id, fields);
                    }
                    self.store
                        .discard_unwritten(&reservation)
                        .map_err(|e| e.to_string())?;
                    if error == VaultError::Unavailable {
                        self.native = None;
                    }
                    return Err(error.to_string());
                }
                match self.store.save_reserved_with_ca(
                    expected,
                    fields.clone(),
                    &reservation,
                    ca.as_ref(),
                ) {
                    Ok(saved) => saved,
                    Err(datastratum_profiles::Error::Storage) => {
                        self.drafts
                            .get_mut(&id)
                            .expect("validated draft")
                            .unconfirmed = Some(Unconfirmed {
                            reservation,
                            fields: fields.clone(),
                        });
                        return self.view(id, fields);
                    }
                    Err(e) => {
                        drop(reservation);
                        self.cleanup();
                        return Err(e.to_string());
                    }
                }
            }
            (ProfileStorage::Session, Some(secret)) => {
                let reference = self.session.create(&secret).map_err(|e| e.to_string())?;
                match self.store.save_with_ca(
                    expected,
                    fields.clone(),
                    Some(reference),
                    ca.as_ref(),
                ) {
                    Ok(value) => value,
                    Err(e) => {
                        let _ = self.session.remove(reference);
                        return Err(e.to_string());
                    }
                }
            }
            (_, None) => self
                .store
                .save_with_ca(expected, fields.clone(), None, ca.as_ref())
                .map_err(|e| e.to_string())?,
        };
        self.finish_save(id, fields, saved)
    }

    pub fn reconcile(&mut self, id: Uuid, fields: ProfileFields) -> Result<ProfileDraft, String> {
        let draft = self.draft(id)?;
        draft.check_settings(&fields)?;
        let write = draft
            .unconfirmed
            .as_ref()
            .ok_or("There is no credential write to check.")?;
        if write.fields != fields {
            return Err("Return to the original credential target to check its status.".into());
        }
        let secret = draft
            .staged(&fields)
            .ok_or("The credential draft has closed.")?;
        let expected = draft.base.as_ref().map(|p| (p.id, p.revision));
        let reference = write.reservation.reference();
        if let Some(profile) = self
            .store
            .adopted_native(reference)
            .map_err(|e| e.to_string())?
        {
            let same_revision = expected.map_or(profile.revision == 1, |(id, rev)| {
                id == profile.id && rev.checked_add(1) == Some(profile.revision)
            });
            if !same_revision || profile.fields != fields {
                return Err("This profile changed. Reopen it before continuing.".into());
            }
            if fields.ca().is_some() {
                self.store
                    .selected_ca((profile.id, profile.revision))
                    .map_err(|e| e.to_string())?;
            }
            let retired_credential = draft
                .base
                .as_ref()
                .and_then(|p| p.credential)
                .filter(|old| *old != reference);
            return self.finish_save(
                id,
                fields,
                SavedProfile {
                    profile,
                    retired_credential,
                },
            );
        }
        if let Some(owner) = expected {
            self.check_revision(owner)?;
        }
        let ca = self.resolve_ca(draft, &fields)?;
        let read = self.vault(ProfileStorage::Native)?.resolve(reference);
        match read {
            Ok(actual) if actual.expose() == secret.expose() => {
                let write = self
                    .drafts
                    .get_mut(&id)
                    .expect("validated draft")
                    .unconfirmed
                    .take()
                    .expect("pending reservation");
                match self.store.save_reserved_with_ca(
                    expected,
                    fields.clone(),
                    &write.reservation,
                    ca.as_ref(),
                ) {
                    Ok(saved) => self.finish_save(id, fields, saved),
                    Err(error) => {
                        self.drafts
                            .get_mut(&id)
                            .expect("validated draft")
                            .unconfirmed = Some(write);
                        Err(error.to_string())
                    }
                }
            }
            confirmed @ (Ok(_) | Err(VaultError::Missing)) => {
                // The item is absent or belongs to another writer. Never touch an
                // item whose bytes differ from the value approved for this draft.
                let draft = self.drafts.get_mut(&id).expect("validated draft");
                self.store
                    .discard_unwritten(
                        &draft
                            .unconfirmed
                            .as_ref()
                            .expect("pending reservation")
                            .reservation,
                    )
                    .map_err(|e| e.to_string())?;
                draft.unconfirmed = None;
                if confirmed.is_ok() {
                    draft.pending = None;
                }
                self.view(id, fields)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn finish_save(
        &mut self,
        id: Uuid,
        fields: ProfileFields,
        saved: SavedProfile,
    ) -> Result<ProfileDraft, String> {
        let draft = self.drafts.get_mut(&id).expect("validated draft");
        let window_owner = draft.window_owner.clone();
        let carry_override = draft
            .base
            .as_ref()
            .is_some_and(|old| same_credential_target(&old.fields, &fields))
            && draft.staged(&fields).is_none();
        if draft.pending_override && draft.staged(&fields).is_some() {
            let (_, secret) = draft.pending.take().expect("staged override");
            self.overrides
                .insert(saved.profile.id, (saved.profile.revision, secret));
        } else if carry_override
            && let Some((revision, _)) = self.overrides.get_mut(&saved.profile.id)
            && draft
                .base
                .as_ref()
                .is_some_and(|base| base.revision == *revision)
        {
            *revision = saved.profile.revision;
        } else {
            self.overrides.remove(&saved.profile.id);
        }
        self.retire_credential(saved.retired_credential);
        self.drafts.insert(
            id,
            Draft {
                window_owner,
                engine: fields.engine(),
                selected_ca: None,
                base: Some(saved.profile),
                reattach_session_at: None,
                pending: None,
                pending_override: false,
                unconfirmed: None,
            },
        );
        self.view(id, fields)
    }
}
