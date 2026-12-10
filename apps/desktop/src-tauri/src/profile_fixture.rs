use super::{
    native_entry::EntryChoice,
    profile_network::Material,
    profiles::{Profiles, id},
    tunnel,
    workbench::Workbench,
};
use datastratum_application::connection::ConnectionMode;
use datastratum_core::{
    ProfileCheckStatus, ProfileEnvironment, ProfileFields, ProfileStorage, SshSettings,
    WorkbenchContext,
};
use datastratum_credentials::SecretValue;
use std::{env, fs, path::Path};

pub(crate) fn fields(ssh: bool) -> ProfileFields {
    ProfileFields {
        name: "Staging acceptance".into(),
        environment: ProfileEnvironment::Staging,
        host: if ssh { "postgres-dev" } else { "localhost" }.into(),
        port: if ssh {
            5432
        } else {
            env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap()
        },
        database: "postgres".into(),
        username: "ds_shell_reader".into(),
        storage: ProfileStorage::Session,
        transport: None,
        authentication: None,
        credential_scope: None,
        mysql: None,
        sqlserver: None,
        key: None,
        mongo: None,
        ssh: ssh.then(|| SshSettings {
            host: "127.0.0.1".into(),
            port: env::var("DS_PROFILE_SSH_PORT").unwrap().parse().unwrap(),
            username: "dsfixture".into(),
        }),
    }
}

async fn live_profile(path: &Path, ssh: bool) {
    let profiles = Profiles::new(path.to_owned());
    let host = Workbench::new(Some((ConnectionMode::VerifiedTls, path.into())));
    // Closing the launcher session explicitly allows this window to select a
    // saved profile. A later Retry must never switch back to the launcher.
    let _ = host.close().await;
    let draft = profiles.run(|r| r.open(None)).await.unwrap();
    let draft = id(&draft.draft_id).unwrap();
    let fields = fields(ssh);
    let input = fields.clone();
    let password = env::var("DS_PROFILE_READER_PASSWORD").unwrap();
    let secret = SecretValue::new(password.as_bytes().to_vec());
    let saved = profiles
        .run(move |r| {
            r.accept_entry(
                draft,
                input.clone(),
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )?;
            r.save(draft, input)
        })
        .await
        .unwrap();
    assert!(saved.credential_attached);
    let owner = (
        id(saved.profile_id.as_deref().unwrap()).unwrap(),
        saved.revision,
    );
    let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let material = || {
        let input = fields.clone();
        let profiles = &profiles;
        async move {
            profiles
                .run(move |r| r.material(draft, &input, true))
                .await
                .unwrap()
                .0
        }
    };
    if let Some(bastion) = &fields.ssh {
        let trust = match material().await.connect(Some(&ca)).await {
            Ok(_) => panic!("untrusted bastion accepted"),
            Err(status) => status,
        };
        assert_eq!(trust.status, ProfileCheckStatus::NeedsHostKey);
        let observed = tunnel::observe(bastion).await.unwrap();
        let expected =
            datastratum_profiles::fingerprint(&env::var("DS_PROFILE_TRUSTED_KEY").unwrap())
                .unwrap();
        assert_eq!(
            trust.presented_fingerprint.as_deref(),
            Some(expected.as_str())
        );
        let input = fields.clone();
        profiles
            .run(move |r| r.install_pin(draft, &input, &observed, &expected))
            .await
            .unwrap();
    }
    let wrong_ca = fs::read(env::var("DS_TLS_FIXTURE_UNRELATED_CA").unwrap()).unwrap();
    let mismatch = match material().await.connect(Some(&wrong_ca)).await {
        Ok(_) => panic!("untrusted certificate accepted"),
        Err(status) => status,
    };
    assert_eq!(mismatch.status, ProfileCheckStatus::TlsError);
    if !ssh {
        let mut wrong_login = material().await;
        wrong_login.secret = Some(SecretValue::new(
            uuid::Uuid::new_v4().to_string().into_bytes(),
        ));
        let check = match wrong_login.connect(Some(&ca)).await {
            Ok(_) => panic!("incorrect database password accepted"),
            Err(check) => check,
        };
        assert_eq!(check.status, ProfileCheckStatus::AuthError);
        assert_eq!(check.sqlstate.as_deref(), Some("28P01"));
    }
    let test = material().await.connect(Some(&ca)).await.unwrap();
    test.session.close().await.unwrap();
    assert_eq!(
        host.context(false).await.unwrap(),
        WorkbenchContext::Disconnected
    );
    let live = material().await.connect(Some(&ca)).await.unwrap();
    let WorkbenchContext::Connected { target } = host
        .connect_saved(live, owner, fields.clone(), &profiles)
        .await
        .unwrap()
    else {
        panic!("saved session unavailable")
    };
    assert_eq!(target.connection_id, owner.0.to_string());
    assert_eq!(target.connection_revision, owner.1);
    let page = host
        .objects(&target.session_id, &target.schema, None, 5, false)
        .await
        .unwrap();
    assert!(page.objects.iter().any(|o| o.name == "desktop_tls_sample"));
    // Use the same saved-revision material as a new SQL tab. The isolated
    // fixture supplies its private CA without installing it in the OS trust store.
    let mut editor = profiles
        .run(move |registry| registry.saved_material(owner))
        .await
        .unwrap()
        .connect(Some(&ca))
        .await
        .unwrap();
    let mut identity = Vec::new();
    editor
        .session
        .operation()
        .unwrap()
        .run(
            "SELECT current_user::text, ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[],
            datastratum_postgres::PageLimits::default(),
            |event| {
                if let datastratum_postgres::Event::Page(page) = event {
                    identity.extend(page.rows);
                }
                std::future::ready(Ok(()))
            },
        )
        .await
        .unwrap();
    assert_eq!(
        identity,
        [vec![
            datastratum_core::Value::Text("ds_shell_reader".into()),
            datastratum_core::Value::Bool(true)
        ]]
    );
    if ssh {
        if env::var_os("DS_TLS_SSH_BACKUP").is_some() {
            use datastratum_postgres::backup;
            let origin = backup::probe(&mut editor.session).await.unwrap();
            let tools = backup::discover(origin.major).unwrap();
            let access = backup::Access {
                host: &fields.host,
                hostaddr: None,
                port: fields.port,
                database: &fields.database,
                user: &fields.username,
                password: password.as_bytes(),
                ca_pem: Some(&ca),
            };
            let stop = std::sync::atomic::AtomicBool::new(false);
            let archive = backup::dump(
                &mut editor.session,
                &origin,
                &access,
                &tools,
                &path.join("ssh-backup.dump"),
                &stop,
            )
            .await
            .unwrap();
            assert_eq!(archive.baseline.tables, 1);
            assert_eq!(archive.baseline.rows, 1);
            backup::verify_archive_toc(&archive, &tools, &stop)
                .await
                .unwrap();
        }
        let mut observer = material().await.connect(Some(&ca)).await.unwrap();
        check_ssh_cancellation(&mut editor.session, &mut observer.session).await;
        observer.session.close().await.unwrap();
    }
    editor.session.close().await.unwrap();
    host.disconnect(owner.0, id(&target.session_id).unwrap())
        .await
        .unwrap();
    assert_eq!(
        host.context(false).await.unwrap(),
        WorkbenchContext::Disconnected
    );
    let mut reopened_fields = fields.clone();
    if !ssh {
        let second = material().await.connect(Some(&ca)).await.unwrap();
        let WorkbenchContext::Connected { target } = host
            .connect_saved(second, owner, fields.clone(), &profiles)
            .await
            .unwrap()
        else {
            panic!("second session missing")
        };
        let other = Profiles::new(path.into());
        reopened_fields.name = "Renamed in another window".into();
        let edited = reopened_fields.clone();
        other
            .run(move |r| {
                let draft = r.open(Some(owner.0))?;
                r.save(id(&draft.draft_id)?, edited)
            })
            .await
            .unwrap();
        assert!(
            host.objects(&target.session_id, &target.schema, None, 5, false)
                .await
                .is_err()
        );
        assert_eq!(
            host.context(true).await.unwrap(),
            WorkbenchContext::ProfileClosed { changed: true }
        );
    }
    drop(profiles);
    let reopened = Profiles::new(path.into());
    let after = reopened.run(move |r| r.open(Some(owner.0))).await.unwrap();
    assert!(!after.credential_attached);
    assert_eq!(after.fields, reopened_fields);
    for name in ["profiles.sqlite", "activity.sqlite"] {
        assert!(
            !fs::read(path.join(name))
                .unwrap()
                .windows(password.len())
                .any(|s| s == password.as_bytes())
        );
    }
}

async fn check_ssh_cancellation(
    session: &mut datastratum_postgres::Session,
    observer: &mut datastratum_postgres::Session,
) {
    use datastratum_postgres::{CancelDispatch, Error, Event, PageLimits};
    use std::{future::ready, time::Duration};
    let op = session.operation().unwrap();
    let cancel = op.cancellation();
    let wait = async {
        loop {
            let mut active = false;
            observer.operation().unwrap().run(
                "SELECT EXISTS(SELECT FROM pg_catalog.pg_stat_activity WHERE query='SELECT pg_catalog.pg_sleep(15)' AND wait_event='PgSleep')",
                &[], PageLimits::default(), |e| {
                    if let Event::Page(page) = e {
                        active = page.rows == [vec![datastratum_core::Value::Bool(true)]];
                    }
                    ready(Ok(()))
                }).await.unwrap();
            if active {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(cancel.request().await.unwrap(), CancelDispatch::Requested);
    };
    let run = op.run(
        "SELECT pg_catalog.pg_sleep(15)",
        &[],
        PageLimits::default(),
        |_| ready(Ok(())),
    );
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(run, wait) })
            .await
            .unwrap();
    assert!(matches!(result, Err(Error::Database { sqlstate, .. }) if sqlstate == "57014"));
}

#[tokio::test]
#[ignore = "requires the private TLS profile fixture"]
async fn saved_direct_profile_connects_and_disconnects() {
    let dir = tempfile::tempdir().unwrap();
    live_profile(dir.path(), false).await;
}

#[tokio::test]
#[ignore = "requires the private SSH/TLS profile fixture"]
async fn saved_profile_through_pinned_ssh() {
    live_profile(Path::new(&env::var("DS_PROFILE_STATE").unwrap()), true).await;
}

#[tokio::test]
#[ignore = "requires the replacement host on the original fixture port"]
async fn replacement_bastion_blocks_saved_profile() {
    let profiles = Profiles::new(env::var("DS_PROFILE_STATE").unwrap().into());
    let fields = fields(true);
    let pinned = profiles
        .run({
            let input = fields.clone();
            move |r| r.pinned(&input)
        })
        .await
        .unwrap();
    assert!(pinned.is_some());
    let material = Material {
        ca: None,
        fields,
        pinned,
        secret: None,
    };
    let result = match material.connect(None).await {
        Ok(_) => panic!("changed bastion accepted"),
        Err(check) => check,
    };
    assert_eq!(result.status, ProfileCheckStatus::ChangedHostKey);
    assert_ne!(result.pinned_fingerprint, result.presented_fingerprint);
}

/// Start a saved TLS profile using the disposable fixture role and session credential.
#[cfg(feature = "fixtures")]
pub(crate) async fn connect_saved_fixture(
    workbench: &Workbench,
    profiles: &Profiles,
    prior: Option<uuid::Uuid>,
) -> (uuid::Uuid, String) {
    connect_fixture_fields(workbench, profiles, prior, fields(false)).await
}

#[cfg(feature = "fixtures")]
pub(crate) async fn connect_fixture_fields(
    workbench: &Workbench,
    profiles: &Profiles,
    prior: Option<uuid::Uuid>,
    new_fields: ProfileFields,
) -> (uuid::Uuid, String) {
    let owner = profiles
        .run(move |r| {
            let v = r.open(prior)?;
            let draft = id(&v.draft_id)?;
            let fields = prior.map(|_| v.fields).unwrap_or(new_fields);
            let entry = r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    storage: ProfileStorage::Session,
                    secret: SecretValue::new(
                        env::var("DS_PROFILE_READER_PASSWORD").unwrap().into_bytes(),
                    ),
                }),
            )?;
            let saved = if prior.is_some() {
                entry
            } else {
                r.save(draft, fields)?
            };
            Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
        })
        .await
        .unwrap();
    let material = profiles
        .run(move |r| r.saved_material(owner))
        .await
        .unwrap();
    let fields = material.fields.clone();
    let live = material.connect(profiles.fixture_ca()).await.unwrap();
    let WorkbenchContext::Connected { target } = workbench
        .connect_saved(live, owner, fields, profiles)
        .await
        .unwrap()
    else {
        panic!("missing saved PostgreSQL session")
    };
    (owner.0, target.session_id)
}
