//! Exercise the normal command handlers against the two disposable, verified-TLS servers.
use crate::{
    MongoBrowser, Workbench, desktop_context,
    native_entry::EntryChoice,
    profile_commands::{profile_connect, profile_disconnect, profile_save, profile_test},
    profiles::{Profiles, id},
    workbench_context,
};
use datastratum_core::{
    MysqlIdentityState, ProfileCheckStatus, ProfileDraft, ProfileEngine, ProfileStorage,
    WorkbenchContext,
};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{
    App, Manager,
    test::{MockRuntime, mock_builder},
};
use tokio::time::{sleep, timeout};

pub(super) async fn draft(
    app: &App<MockRuntime>,
    root: &Path,
    engine: ProfileEngine,
    other: bool,
) -> ProfileDraft {
    draft_as(app, root, engine, other, "ds_profile_reader").await
}

pub(super) async fn draft_as(
    app: &App<MockRuntime>,
    root: &Path,
    engine: ProfileEngine,
    other: bool,
    username: &str,
) -> ProfileDraft {
    let username = username.to_owned();
    let root = root.to_owned();
    app.state::<Profiles>()
        .run(move |r| {
            let draft = r.open_engine(None, Some(engine))?;
            let draft_id = id(&draft.draft_id)?;
            let mut fields = draft.fields;
            assert_eq!(fields.port, 3306);
            fields.name = if other {
                "Second target"
            } else {
                "Pinned database"
            }
            .into();
            fields.host = "127.0.0.1".into();
            fields.port = fs::read_to_string(root.join("port"))
                .unwrap()
                .parse()
                .unwrap();
            fields.username = username;
            fields.database = "datastratum_fixture".into();
            fields.storage = ProfileStorage::Session;
            let fields = r
                .select_ca(
                    draft_id,
                    fields,
                    SelectedCa::read(&root.join("ca.crt")).unwrap(),
                )?
                .fields;
            let mut pass = fs::read(root.join("reader")).unwrap();
            assert_eq!(pass.pop(), Some(b'\n'));
            r.accept_entry(
                draft_id,
                fields,
                Some(EntryChoice {
                    secret: SecretValue::new(pass),
                    storage: ProfileStorage::Session,
                }),
            )
        })
        .await
        .unwrap()
}
async fn connect(
    app: &App<MockRuntime>,
    draft: &ProfileDraft,
) -> Result<WorkbenchContext, serde_json::Value> {
    profile_connect(
        app.state(),
        app.state(),
        crate::workspaces::Scoped::sole(app.handle()),
        draft.draft_id.clone(),
        draft.fields.clone(),
    )
    .await
}
async fn save(app: &App<MockRuntime>, draft: &ProfileDraft) -> ProfileDraft {
    profile_save(
        app.state(),
        app.state(),
        crate::workbench_windows::WindowOwner::primary(),
        draft.draft_id.clone(),
        draft.fields.clone(),
    )
    .await
    .unwrap()
}
async fn stamp(root: &Path, step: &str) {
    fs::write(root.join(step), []).unwrap();
    timeout(Duration::from_secs(25), async {
        while !root.join(format!("{step}.ok")).exists() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("fixture observer");
}
#[test]
#[ignore = "requires scripts/check-mysql-profile-desktop.py and its private fixture servers"]
fn saved_family_has_one_owned_socket_and_never_routes_to_postgres() {
    let root = PathBuf::from(std::env::var_os("DATASTRATUM_MYSQL_PROOF").unwrap());
    let family = fs::read_to_string(root.join("family")).unwrap();
    let (engine, other) = if family == "mysql" {
        (ProfileEngine::Mysql, ProfileEngine::Mariadb)
    } else {
        assert_eq!(family, "mariadb");
        (ProfileEngine::Mariadb, ProfileEngine::Mysql)
    };
    let temp = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(temp.path().into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .build(desktop_context())
        .unwrap();
    tauri::async_runtime::block_on(async {
        let good = draft(&app, &root, engine, false).await;
        assert!(connect(&app, &good).await.unwrap_err().is_string());
        let tested = profile_test(
            app.state(),
            app.state(),
            crate::workbench_windows::WindowOwner::primary(),
            good.draft_id.clone(),
            good.fields.clone(),
        )
        .await
        .unwrap();
        assert_eq!(tested.status, ProfileCheckStatus::Ok);
        assert_eq!(
            tested.mysql_identity.unwrap().state,
            MysqlIdentityState::Reported
        );
        let saved = save(&app, &good).await;
        stamp(&root, "saved").await;
        let WorkbenchContext::Connected { target } = connect(&app, &saved).await.unwrap() else {
            panic!("new pinned connection")
        };
        assert_eq!(target.connection_revision, 1);
        assert_eq!(target.mysql_username.as_deref(), Some("ds_profile_reader"));
        assert_eq!(
            target.mysql_identity.as_ref().unwrap().database.as_deref(),
            Some("datastratum_fixture")
        );
        let wb = app.state::<crate::workspaces::Workspaces>().sole();
        let session = id(&target.session_id).unwrap();
        assert!(wb.open_editor(session).await.is_err());
        assert!(
            wb.objects(&target.session_id, "public", None, 1, false)
                .await
                .is_err()
        );
        assert!(wb.disconnect(uuid::Uuid::new_v4(), session).await.is_err());
        let wrong = draft(&app, &root, other, true).await;
        let check = profile_test(
            app.state(),
            app.state(),
            crate::workbench_windows::WindowOwner::primary(),
            wrong.draft_id.clone(),
            wrong.fields.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            check.mysql_identity.unwrap().state,
            MysqlIdentityState::Mismatch
        );
        let wrong = save(&app, &wrong).await;
        assert!(connect(&app, &wrong).await.unwrap_err().is_string());
        assert_eq!(
            workbench_context(
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                None
            )
            .await
            .unwrap(),
            WorkbenchContext::Connected {
                target: target.clone()
            }
        );
        stamp(&root, "kill").await;
        assert_eq!(
            workbench_context(
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                None
            )
            .await
            .unwrap(),
            WorkbenchContext::ProfileClosed { changed: false }
        );
        let err = connect(&app, &wrong).await.unwrap_err();
        assert_eq!(err["mysqlIdentity"]["state"], "mismatch");
        let WorkbenchContext::Connected { target: second } = connect(&app, &saved).await.unwrap()
        else {
            panic!("new saved connection")
        };
        assert_ne!(second.session_id, target.session_id);
        assert!(
            profile_disconnect(
                app.state(),
                app.state(),
                crate::workspaces::Scoped::sole(app.handle()),
                crate::workspaces::Scoped::sole(app.handle()),
                target.connection_id.clone(),
                target.session_id
            )
            .await
            .is_err()
        );
        let peer = Profiles::new(temp.path().into());
        let owner = id(&target.connection_id).unwrap();
        peer.run(move |r| {
            let edit = r.open_engine(Some(owner), None)?;
            let mut fields = edit.fields;
            fields.name = "Revised externally".into();
            r.save(id(&edit.draft_id)?, fields)
        })
        .await
        .unwrap();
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
        assert!(!wb.has_active(None).await);
        assert_eq!(
            fs::read_dir(temp.path().join("activity.sqlite.sessions"))
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name() != "registry.lock")
                .count(),
            0
        );
    })
}
