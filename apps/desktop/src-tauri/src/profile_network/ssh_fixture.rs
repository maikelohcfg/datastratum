//! Live proof that saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles
//! open every session through a pinned bastion. `scripts/check-ssh-engines.py`
//! prepares the private TLS servers and the bastion, observes the database
//! side at each stamped step and replaces the bastion when asked.
use super::Material;
use crate::{
    native_entry::EntryChoice,
    profiles::{Profiles, id},
    tunnel,
};
use datastratum_application::mongo::MongoConnection;
use datastratum_core::{
    ProfileCheck, ProfileCheckStatus, ProfileEngine, ProfileFields, ProfileStorage, SshSettings,
};
use datastratum_credentials::SecretValue;
use datastratum_keyvalue::KeyConnection;
use datastratum_mysql::MysqlConnection;
use datastratum_profiles::SelectedCa;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

struct Proof(PathBuf);

impl Proof {
    fn read(&self, name: &str) -> String {
        let text = fs::read_to_string(self.0.join(name)).unwrap();
        text.strip_suffix('\n').unwrap_or(&text).to_owned()
    }

    /// Hand one step to the external observer and wait for its verdict.
    async fn stamp(&self, step: &str) {
        fs::write(self.0.join(step), []).unwrap();
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if self.0.join(format!("{step}.ok")).exists() {
                return;
            }
            if let Ok(reason) = fs::read_to_string(self.0.join(format!("{step}.fail"))) {
                panic!("observer rejected {step}: {reason}");
            }
            assert!(Instant::now() < deadline, "observer did not answer {step}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

enum Live {
    Mysql(Vec<MysqlConnection>),
    Key(KeyConnection),
    Mongo(Box<MongoConnection>),
}

impl Live {
    async fn exercise(&mut self) -> Result<(), String> {
        match self {
            Self::Mysql(sessions) => {
                for session in sessions {
                    session.ping().await.map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            Self::Key(client) => client.scan().await.map(drop).map_err(|e| e.to_string()),
            Self::Mongo(client) => client.verify().await.map_err(|e| e.to_string()),
        }
    }

    async fn close(self) {
        match self {
            Self::Mysql(sessions) => {
                for session in sessions {
                    session.close().await.unwrap();
                }
            }
            Self::Key(client) => drop(client),
            Self::Mongo(client) => client.close().await.unwrap(),
        }
    }
}

async fn attempt(
    engine: ProfileEngine,
    material: Material,
    owner: (uuid::Uuid, u32),
) -> Result<Live, ProfileCheck> {
    match engine {
        ProfileEngine::Mysql | ProfileEngine::Mariadb => {
            material.connect_mysql().await.map(|c| Live::Mysql(vec![c]))
        }
        ProfileEngine::Redis | ProfileEngine::Valkey => material
            .connect_key()
            .await
            .map(Live::Key)
            .map_err(|e| e.diagnostic()),
        ProfileEngine::Mongodb => material
            .connect_mongo(owner)
            .await
            .map(|c| Live::Mongo(Box::new(c))),
        other => panic!("{other:?} has no SSH profile proof"),
    }
}

fn refused(result: Result<Live, ProfileCheck>, status: ProfileCheckStatus) -> ProfileCheck {
    match result {
        Ok(_) => panic!("expected {status:?}, but the profile connected"),
        Err(check) => {
            assert_eq!(check.status, status, "{}", check.message);
            check
        }
    }
}

/// OpenSSH children of this process. Each one carries one database channel.
fn ssh_children() -> usize {
    let out = std::process::Command::new("pgrep")
        .args(["-P", &std::process::id().to_string(), "-x", "ssh"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().count()
}

async fn settled(open_forwards: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while (ssh_children(), datastratum_ssh::live_forwards()) != (0, open_forwards) {
        assert!(
            Instant::now() < deadline,
            "{} SSH channels and {} forwards remain",
            ssh_children(),
            datastratum_ssh::live_forwards()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/check-ssh-engines.py and its private bastion and TLS servers"]
async fn saved_profile_routes_every_session_through_the_pinned_bastion() {
    let proof = Proof(PathBuf::from(
        std::env::var_os("DATASTRATUM_SSH_PROOF").unwrap(),
    ));
    let engine = match proof.read("engine").as_str() {
        "mysql" => ProfileEngine::Mysql,
        "mariadb" => ProfileEngine::Mariadb,
        "mongodb" => ProfileEngine::Mongodb,
        "redis" => ProfileEngine::Redis,
        "valkey" => ProfileEngine::Valkey,
        other => panic!("unknown engine {other}"),
    };
    let state = proof.0.join("profiles");
    fs::create_dir_all(&state).unwrap();
    let profiles = Profiles::new(state);
    let bastion = SshSettings {
        host: "127.0.0.1".into(),
        port: proof.read("bastion_port").parse().unwrap(),
        username: "dsfixture".into(),
    };
    let (host, port, database, user) = (
        proof.read("host"),
        proof.read("port").parse::<u16>().unwrap(),
        proof.read("database"),
        proof.read("user"),
    );
    let secret = proof.read("password").into_bytes();
    let ca = SelectedCa::read(&proof.0.join("ca.crt")).unwrap();
    let route = bastion.clone();
    let entry = secret.clone();
    let (draft, fields, owner) = profiles
        .run(move |r| {
            let opened = r.open_engine(None, Some(engine))?;
            let draft = id(&opened.draft_id)?;
            let mut fields: ProfileFields = opened.fields;
            fields.name = "Routed proof".into();
            fields.host = host;
            fields.port = port;
            fields.database = database;
            fields.username = user;
            fields.storage = ProfileStorage::Session;
            fields.ssh = Some(route);
            if let Some(mongo) = fields.mongo.as_mut() {
                mongo.auth_database = Some("admin".into());
            }
            let fields = r.select_ca(draft, fields, ca)?.fields;
            r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(entry),
                    storage: ProfileStorage::Session,
                }),
            )?;
            let saved = r.save(draft, fields.clone())?;
            Ok((
                draft,
                fields,
                (id(saved.profile_id.as_deref().unwrap())?, saved.revision),
            ))
        })
        .await
        .unwrap();
    let saved = || {
        let profiles = &profiles;
        async move {
            profiles
                .run(move |r| r.saved_material(owner))
                .await
                .unwrap()
        }
    };

    // An unknown bastion stops before any channel or forward exists.
    let trusted = proof.read("trusted_key");
    let expected = datastratum_profiles::fingerprint(&trusted).unwrap();
    let unknown = refused(
        attempt(engine, saved().await, owner).await,
        ProfileCheckStatus::NeedsHostKey,
    );
    assert_eq!(unknown.presented_fingerprint.as_deref(), Some(&*expected));
    settled(0).await;
    let observed = tunnel::observe(&bastion).await.unwrap();
    let pin = fields.clone();
    profiles
        .run(move |r| r.install_pin(draft, &pin, &observed, &expected))
        .await
        .unwrap();

    // TLS is verified against the database host and CA, not the forward.
    // An unrelated CA goes through the draft as a user would choose it,
    // with the credential entered again for the changed trust target.
    let unrelated = SelectedCa::read(&proof.0.join("unrelated-ca.crt")).unwrap();
    let (draft_fields, password) = (fields.clone(), secret.clone());
    let wrong_ca = profiles
        .run(move |r| {
            let fields = r.select_ca(draft, draft_fields, unrelated)?.fields;
            r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(password),
                    storage: ProfileStorage::Session,
                }),
            )?;
            Ok(r.material(draft, &fields, false)?.0)
        })
        .await
        .unwrap();
    refused(
        attempt(engine, wrong_ca, owner).await,
        ProfileCheckStatus::TlsError,
    );
    let mut wrong_name = saved().await;
    wrong_name.fields.host = proof.read("misnamed");
    refused(
        attempt(engine, wrong_name, owner).await,
        ProfileCheckStatus::TlsError,
    );
    settled(0).await;

    // Every session opened from the saved profile, including a second MySQL
    // editor session, gets its own route through the bastion.
    let connect = || async {
        let mut live = attempt(engine, saved().await, owner).await.unwrap();
        if let Live::Mysql(sessions) = &mut live {
            sessions.push(saved().await.connect_mysql_editor().await.unwrap());
        }
        live.exercise().await.unwrap();
        live
    };
    let forwards = match engine {
        ProfileEngine::Mysql | ProfileEngine::Mariadb => 2,
        ProfileEngine::Mongodb => 1,
        _ => 0,
    };
    let live = connect().await;
    assert_eq!(datastratum_ssh::live_forwards(), forwards);
    assert!(ssh_children() >= 1);
    proof.stamp("connected").await;
    live.close().await;
    settled(0).await;
    proof.stamp("closed").await;

    // A dropped bastion ends the sessions. The next operation fails and the
    // route does not reconnect or resend anything on its own.
    let mut live = connect().await;
    proof.stamp("drop").await;
    let failure = live.exercise().await.unwrap_err();
    fs::write(proof.0.join("failure"), failure).unwrap();
    proof.stamp("failed").await;
    drop(live);
    settled(0).await;

    // The same address now presents a different host key.
    proof.stamp("replace").await;
    let changed = refused(
        attempt(engine, saved().await, owner).await,
        ProfileCheckStatus::ChangedHostKey,
    );
    assert_ne!(changed.presented_fingerprint, changed.pinned_fingerprint);
    settled(0).await;

    // With the original bastion back, quit while a session is open. No
    // destructor runs, as when the app exits. The observer checks that the
    // server sessions and the OpenSSH processes end with this process.
    proof.stamp("restore").await;
    let live = connect().await;
    assert!(ssh_children() >= 1);
    fs::write(proof.0.join("quit"), []).unwrap();
    std::mem::forget(live);
    std::process::exit(0);
}
