use crate::{
    MongoBrowser, Workbench, desktop_context,
    mongo_browser::mongo_open,
    native_entry::EntryChoice,
    profile_commands::profile_connect,
    profiles::{Profiles, id},
    workbench_context,
};
use datastratum_core::{
    MongoErrorKind, MongoSlot, ProfileDraft, ProfileEngine, ProfileEnvironment, ProfileFields,
    ProfileStorage, WorkbenchContext,
};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use std::{env, fs, path::Path, time::Duration};
use tauri::{
    App, Manager,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{sleep, timeout},
};

fn host(directory: &Path) -> App<MockRuntime> {
    mock_builder()
        .manage(Profiles::new(directory.into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .build(desktop_context())
        .unwrap()
}

fn fields(port: u16) -> ProfileFields {
    ProfileFields {
        name: "Read-only connection".into(),
        environment: ProfileEnvironment::Development,
        host: "127.0.0.1".into(),
        port,
        database: "fixture".into(),
        username: "reader".into(),
        storage: ProfileStorage::Session,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mysql: None,
        sqlserver: None,
        key: None,
        mongo: Some(Default::default()),
    }
}

struct Changes {
    saved: ProfileDraft,
    other: Profiles,
    edit: ProfileDraft,
}

impl Changes {
    async fn prepare(
        app: &App<MockRuntime>,
        mut fields: ProfileFields,
        secret: SecretValue,
        ca: Option<SelectedCa>,
    ) -> Self {
        let profiles = app.state::<Profiles>();
        let saved = profiles
            .run(move |registry| {
                let draft = id(&registry
                    .open_engine(None, Some(ProfileEngine::Mongodb))?
                    .draft_id)?;
                if let Some(ca) = ca {
                    fields = registry.select_ca(draft, fields, ca)?.fields;
                }
                registry.accept_entry(
                    draft,
                    fields.clone(),
                    Some(EntryChoice {
                        secret,
                        storage: ProfileStorage::Session,
                    }),
                )?;
                registry.save(draft, fields)
            })
            .await
            .unwrap();
        assert!(saved.credential_attached);
        let owner = id(saved.profile_id.as_deref().unwrap()).unwrap();
        let other = Profiles::new(profiles.directory());
        let edit = other
            .run(move |r| r.open_engine(Some(owner), None))
            .await
            .unwrap();
        assert_eq!(saved.revision, edit.revision);
        Self { saved, other, edit }
    }

    async fn rename(&self) {
        let mut fields = self.edit.fields.clone();
        fields.name = "Changed in another window".into();
        let draft = id(&self.edit.draft_id).unwrap();
        let updated = self
            .other
            .run(move |r| r.save(draft, fields))
            .await
            .unwrap();
        assert_eq!(updated.revision, self.saved.revision + 1);
    }

    async fn connect(&self, app: &App<MockRuntime>) -> Result<WorkbenchContext, String> {
        profile_connect(
            app.state(),
            app.state(),
            crate::workspaces::Scoped::sole(app.handle()),
            self.saved.draft_id.clone(),
            self.saved.fields.clone(),
        )
        .await
        .map_err(|error| error.as_str().expect("MongoDB diagnostic").to_owned())
    }
}

#[test]
fn changed_during_failed_connect() {
    let directory = tempfile::tempdir().unwrap();
    let app = host(directory.path());
    block_on(async {
        let endpoint = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let changes = Changes::prepare(
            &app,
            fields(endpoint.local_addr().unwrap().port()),
            SecretValue::new(b"disposable-fixture".to_vec()),
            None,
        )
        .await;
        let reject_tls = async {
            let (mut stream, _) = endpoint.accept().await.unwrap();
            let mut header = [0; 5];
            stream.read_exact(&mut header).await.unwrap();
            assert_eq!(&header[..2], &[22, 3], "expected a TLS handshake record");
            changes.rename().await;
            // A fatal handshake_failure alert. Drop the listener before the driver can retry.
            drop(endpoint);
            stream.write_all(&[21, 3, 3, 0, 2, 2, 40]).await.unwrap();
        };
        let (outcome, ()) = timeout(Duration::from_secs(20), async {
            tokio::join!(changes.connect(&app), reject_tls)
        })
        .await
        .expect("timed out waiting for the TLS handshake and Connect result");
        assert_eq!(
            outcome.unwrap_err(),
            "This profile changed. Reopen it before continuing."
        );
        assert_eq!(
            workbench_context(
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                None
            )
            .await
            .unwrap(),
            WorkbenchContext::Disconnected,
        );
    });
}

async fn saved_fixture(app: &App<MockRuntime>) -> Changes {
    let mut fields = fields(env::var("DS_MONGO_PORT").unwrap().parse().unwrap());
    fields.database = env::var("DS_MONGO_DATABASE").unwrap();
    fields.username = env::var("DS_MONGO_USERNAME").unwrap();
    fields.mongo.as_mut().unwrap().auth_database =
        Some(env::var("DS_MONGO_AUTH_DATABASE").unwrap());
    let ca = SelectedCa::read(Path::new(&env::var_os("DS_MONGO_CA_FILE").unwrap())).unwrap();
    let password = fs::read_to_string(env::var_os("DS_MONGO_PASSWORD_FILE").unwrap()).unwrap();
    let secret = SecretValue::new(password.trim_end_matches(['\r', '\n']).as_bytes().to_vec());
    Changes::prepare(app, fields, secret, Some(ca)).await
}

#[test]
#[ignore = "requires the restricted check-mongo-browse TLS fixture"]
fn live_changed_during_denied_read() {
    assert_eq!(env::var("DS_MONGO_HOST").unwrap(), "127.0.0.1");
    let directory = tempfile::tempdir().unwrap();
    let app = host(directory.path());
    block_on(async {
        let changes = saved_fixture(&app).await;
        let WorkbenchContext::Connected { target } = changes.connect(&app).await.unwrap() else {
            panic!("fixture connection did not open");
        };
        let denied = |generation| {
            mongo_open(
                crate::workspaces::Scoped::sole(app.handle()),
                target.session_id.clone(),
                MongoSlot::Collection,
                generation,
                Some("counts_only".into()),
                None,
                1,
                None,
                None,
            )
        };
        let original = denied(1).await.unwrap_err();
        assert_eq!(
            (original.kind, original.code),
            (MongoErrorKind::PermissionDenied, Some(13))
        );

        // A shared read lock delays the next audited operation's commit. Its rollback
        // journal appears after the entry revision check and stays visible until release.
        let mut journal =
            rusqlite::Connection::open(directory.path().join("activity.sqlite")).unwrap();
        let barrier = journal.transaction().unwrap();
        let failures =
            "SELECT count(*) FROM operation WHERE action='document_browse' AND state='failed'";
        assert_eq!(
            barrier
                .query_row(failures, [], |r| r.get::<_, u32>(0))
                .unwrap(),
            1
        );
        let pending = directory.path().join("activity.sqlite-journal");
        assert!(!pending.try_exists().unwrap());
        let revise_before_read = async {
            while !pending.try_exists().unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
            changes.rename().await;
            barrier.rollback().unwrap();
        };
        let (outcome, ()) = timeout(Duration::from_secs(15), async {
            tokio::join!(denied(2), revise_before_read)
        })
        .await
        .expect("timed out waiting for the audited read and revision update");
        let fault = outcome.unwrap_err();
        assert_eq!((fault.kind, fault.code), (MongoErrorKind::Stale, None));
        assert_eq!(
            journal
                .query_row(failures, [], |r| r.get::<_, u32>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            workbench_context(
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                None
            )
            .await
            .unwrap(),
            WorkbenchContext::ProfileClosed { changed: true },
        );
    });
}

#[test]
#[ignore = "requires the restricted check-mongo-browse TLS fixture"]
fn live_revision_changed_while_aggregation_waited_for_admission() {
    let directory = tempfile::tempdir().unwrap();
    let app = host(directory.path());
    block_on(async {
        let changes = saved_fixture(&app).await;
        let WorkbenchContext::Connected { target } = changes.connect(&app).await.unwrap() else {
            panic!("fixture connection did not open");
        };
        mongo_open(
            crate::workspaces::Scoped::sole(app.handle()),
            target.session_id.clone(),
            MongoSlot::Catalog,
            1,
            None,
            None,
            100,
            None,
            None,
        )
        .await
        .unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let run = crate::mongo_browser::aggregation::mongo_aggregate_run(
            crate::workspaces::Scoped::sole(app.handle()),
            crate::workspaces::Scoped::sole(app.handle()),
            target.session_id,
            "activity".into(),
            id.clone(),
            datastratum_core::MongoAggregateSpec {
                filter: None,
                group_field: None,
                descending: true,
                limit: 1,
            },
        );
        let mut journal =
            rusqlite::Connection::open(directory.path().join("activity.sqlite")).unwrap();
        let barrier = journal.transaction().unwrap();
        let sql = "SELECT count(*) FROM operation WHERE action='document_aggregate'";
        assert_eq!(
            barrier.query_row(sql, [], |r| r.get::<_, u32>(0)).unwrap(),
            0
        );
        let pending = directory.path().join("activity.sqlite-journal");
        let revise = async {
            while !pending.try_exists().unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
            changes.rename().await;
            barrier.rollback().unwrap();
        };
        let (receipt, ()) = timeout(Duration::from_secs(15), async { tokio::join!(run, revise) })
            .await
            .unwrap();
        assert_eq!(receipt.unwrap_err().kind, MongoErrorKind::Stale);
        let result: String = journal
            .query_row("SELECT state FROM operation WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(result, "failed");
        assert_eq!(
            workbench_context(
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                None
            )
            .await
            .unwrap(),
            WorkbenchContext::ProfileClosed { changed: true }
        );
    });
}
