use datastratum_core::{
    KeyProfileEngine, KeyProfileSettings, MongoProfileSettings, MysqlProfileEngine,
    MysqlProfileSettings, ProfileEngine, ProfileEnvironment, ProfileFields, ProfileStorage,
    SshSettings,
};
use datastratum_profiles::{ProfileStore, same_credential_target, validate};

fn base(host: &str, port: u16, database: &str) -> ProfileFields {
    ProfileFields {
        name: "Routed".into(),
        environment: ProfileEnvironment::Staging,
        host: host.into(),
        port,
        database: database.into(),
        username: "reader".into(),
        storage: ProfileStorage::Session,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: Some(SshSettings {
            host: "Jump.Example.Test".into(),
            port: 2222,
            username: "tunnel".into(),
        }),
        mongo: None,
        key: None,
        mysql: None,
        sqlserver: None,
    }
}

fn routed() -> Vec<(ProfileEngine, ProfileFields)> {
    let mut mysql = base("mysql.example.test", 3306, "app");
    mysql.mysql = Some(MysqlProfileSettings {
        engine: MysqlProfileEngine::Mysql,
        ca: None,
    });
    let mut mariadb = mysql.clone();
    mariadb.mysql.as_mut().unwrap().engine = MysqlProfileEngine::Mariadb;
    let mut mongo = base("mongo.example.test", 27017, "app");
    mongo.mongo = Some(MongoProfileSettings {
        auth_database: Some("admin".into()),
        ca: None,
    });
    let mut redis = base("redis.example.test", 6379, "3");
    redis.key = Some(KeyProfileSettings {
        engine: KeyProfileEngine::Redis,
        ca: None,
    });
    let mut valkey = redis.clone();
    valkey.key.as_mut().unwrap().engine = KeyProfileEngine::Valkey;
    vec![
        (ProfileEngine::Mysql, mysql),
        (ProfileEngine::Mariadb, mariadb),
        (ProfileEngine::Mongodb, mongo),
        (ProfileEngine::Redis, redis),
        (ProfileEngine::Valkey, valkey),
    ]
}

#[test]
fn every_network_engine_saves_and_reopens_its_bastion_route() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut saved = Vec::new();
    {
        let mut store = ProfileStore::open(&path).unwrap();
        for (engine, fields) in routed() {
            validate(&fields).unwrap();
            let profile = store.save(None, fields.clone(), None).unwrap().profile;
            assert_eq!(profile.fields.engine(), engine);
            saved.push((profile.id, fields));
        }
    }
    let store = ProfileStore::open(&path).unwrap();
    for (id, fields) in saved {
        let reopened = store.get(id).unwrap();
        assert_eq!(reopened.fields, fields);
        assert_eq!(
            reopened
                .fields
                .ssh
                .as_ref()
                .map(|s| (s.port, s.username.as_str())),
            Some((2222, "tunnel"))
        );
    }
}

#[test]
fn the_bastion_route_is_part_of_each_credential_target() {
    for (_, fields) in routed() {
        let mut direct = fields.clone();
        direct.ssh = None;
        assert!(same_credential_target(&fields, &fields));
        assert!(!same_credential_target(&fields, &direct));
        let mut other_user = fields.clone();
        other_user.ssh.as_mut().unwrap().username = "other".into();
        assert!(!same_credential_target(&fields, &other_user));
        let mut spelled = fields.clone();
        spelled.ssh.as_mut().unwrap().host = "jump.example.test".into();
        assert!(same_credential_target(&fields, &spelled));
        for (field, value) in [("host", "-oProxyCommand=x"), ("user", "-l"), ("port", "0")] {
            let mut invalid = fields.clone();
            let route = invalid.ssh.as_mut().unwrap();
            match field {
                "host" => route.host = value.into(),
                "user" => route.username = value.into(),
                _ => route.port = 0,
            }
            assert!(validate(&invalid).is_err(), "{field} accepted");
        }
    }
}

#[test]
fn one_pin_serves_every_engine_behind_the_same_bastion() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let mut store = ProfileStore::open(&dir.path().join("profiles.sqlite")).unwrap();
    let mut blob = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20".to_vec();
    blob.extend([7u8; 32]);
    let key = format!(
        "ssh-ed25519 {}",
        base64::engine::general_purpose::STANDARD.encode(&blob)
    );
    let fingerprint = datastratum_profiles::fingerprint(&key).unwrap();
    store
        .compare_install_key("jump.example.test", 2222, &key, &fingerprint)
        .unwrap();
    for (_, fields) in routed() {
        let route = fields.ssh.unwrap();
        assert_eq!(
            store
                .pinned_key(&route.host, route.port)
                .unwrap()
                .as_deref(),
            Some(key.as_str())
        );
    }
}
