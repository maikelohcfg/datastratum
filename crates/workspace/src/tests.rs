use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

const EXAMPLE: &str = "../../docs/design/portable-workspace-v1/example/ecommerce-database";
const CONNECTION: &str = "connections/development.yaml";
const QUERY: &str = "queries/monthly-revenue.sql";
const REVIEWED: &str = "b914c8754f6cf6f234268e9dad03d84ff20f442c3a965e05ac35be526a652178";
const CHANGED: &str = "1cf4ec3ceac716b96e74b1ea88987656d2920fd00d270df3467025809b5889cd";

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(EXAMPLE)
        .canonicalize()
        .unwrap()
}
fn copy_to(dir: &Path) {
    fs::create_dir_all(dir.join("connections")).unwrap();
    fs::create_dir_all(dir.join("queries")).unwrap();
    for path in [MANIFEST, CONNECTION, QUERY] {
        fs::copy(example().join(path), dir.join(path)).unwrap();
    }
}
fn fixture() -> (TempDir, Folder) {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("workspace");
    copy_to(&dir);
    let folder = Folder::open(&dir).unwrap();
    (tmp, folder)
}

#[test]
fn approved_example_and_changed_bytes_reproduce_both_reviewed_hashes() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Folder>();
    send_sync::<Snapshot>();
    let (_tmp, folder) = fixture();
    let published = Folder::open(&example()).unwrap();
    let a = published.inspect().unwrap();
    assert_eq!(a.name, "Ecommerce");
    assert_eq!(a.fingerprint, REVIEWED);
    assert_eq!(a.connections.len(), 1);
    assert_eq!(a.queries[0].connection, a.connections[0].id);
    assert!(folder.inspect().unwrap() == a);
    assert_ne!(folder.identity(), published.identity());
    assert_eq!(
        folder.identity(),
        Folder::open(folder.path()).unwrap().identity()
    );
    let file = folder.path().join(QUERY);
    let sql = fs::read_to_string(&file).unwrap();
    fs::write(&file, sql.replace("LIMIT 12", "LIMIT 24")).unwrap();
    assert_eq!(folder.inspect().unwrap().fingerprint, CHANGED);
    fs::write(&file, b"\xef\xbb\xbfSELECT 42;\r\n").unwrap();
    assert_eq!(
        folder.inspect().unwrap().files[2].content.as_bytes(),
        b"\xef\xbb\xbfSELECT 42;\r\n"
    );
    fs::write(&file, b"SELECT \xff").unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Invalid)));
    fs::write(&file, b"SELECT \0").unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Invalid)));
}

#[test]
fn version_and_v1_fields_are_strict_and_errors_hide_content() {
    let (_tmp, folder) = fixture();
    let original = fs::read_to_string(folder.path().join(CONNECTION)).unwrap();
    for extra in [
        "password: do-not-disclose",
        "id: duplicate",
        "endpoint: https://test.invalid",
    ] {
        fs::write(
            folder.path().join(CONNECTION),
            format!("{original}{extra}\n"),
        )
        .unwrap();
        assert!(matches!(folder.inspect(), Err(Error::Invalid)));
    }
    fs::write(
        folder.path().join(CONNECTION),
        "version: 13\nnew_shape: true\n",
    )
    .unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Incompatible(13))));
    fs::write(
        folder.path().join(MANIFEST),
        "version: 2\nnew_shape: true\n",
    )
    .unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Incompatible(2))));
    fs::write(
        folder.path().join(MANIFEST),
        "version: 1\n---\nname: Ecommerce\n",
    )
    .unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Invalid)));
}

#[test]
fn list_and_byte_budgets_and_unsafe_paths_checked_before_opening() {
    let document = |path: &str| {
        format!(
            "version: 1\nname: Demo\nconnections: [refs.yaml]\nqueries:\n- path: '{path}'\n  connection: demo\n"
        )
    };
    for path in [
        "../bad.sql",
        "a/../bad.sql",
        "a//bad.sql",
        "C:/bad.sql",
        "/etc/bad.sql",
        "a\\bad.sql",
        "a/.git/bad.sql",
        "LPT¹.sql",
        "con.txt/bad.sql",
        "bad.sql.",
    ] {
        assert!(
            matches!(manifest::manifest(&document(path)), Err(Error::Unsafe)),
            "{path}"
        );
    }
    let control = document("bad.sql").replace("'bad.sql'", r#""bad\u0007.sql""#);
    assert!(matches!(manifest::manifest(&control), Err(Error::Unsafe)));
    let base = "version: 1\nname: Demo\nqueries: []\nconnections:\n";
    assert!(matches!(
        manifest::manifest(&format!(
            "{base}{}",
            "- refs.yaml\n".repeat(MAX_CONNECTIONS + 1)
        )),
        Err(Error::Limit)
    ));
    assert!(matches!(
        manifest::manifest(&format!("{base}- café.yaml\n- CAFE\u{301}.yaml\n")),
        Err(Error::Invalid)
    ));
    let (_tmp, folder) = fixture();
    fs::write(
        folder.path().join(CONNECTION),
        vec![b' '; MAX_YAML_BYTES + 1],
    )
    .unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Limit)));
    copy_to(folder.path());
    fs::write(folder.path().join(QUERY), vec![b' '; MAX_SQL_BYTES + 1]).unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Limit)));
    let mut text = fs::read_to_string(folder.path().join(MANIFEST)).unwrap();
    fs::write(folder.path().join(QUERY), vec![b' '; MAX_SQL_BYTES]).unwrap();
    for i in 1..4 {
        text.push_str(&format!(
            "  - path: queries/{i}.sql\n    connection: ecommerce-development\n"
        ));
        fs::copy(
            folder.path().join(QUERY),
            folder.path().join(format!("queries/{i}.sql")),
        )
        .unwrap();
    }
    fs::write(folder.path().join(MANIFEST), text).unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Limit)));
}

#[test]
fn multiple_refs_and_queries_resolve_uniquely() {
    let (_tmp, folder) = fixture();
    let dir = folder.path();
    let manifest = fs::read_to_string(dir.join(MANIFEST))
        .unwrap()
        .replace("queries:\n", "  - connections/other.yaml\nqueries:\n")
        + "  - path: queries/other.sql\n    connection: other\n";
    fs::write(dir.join(MANIFEST), &manifest).unwrap();
    let original = fs::read_to_string(dir.join(CONNECTION)).unwrap();
    fs::write(dir.join("connections/other.yaml"), &original).unwrap();
    fs::write(dir.join("queries/other.sql"), "-- unsent\n").unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Invalid)));
    fs::write(
        dir.join("connections/other.yaml"),
        original.replace("ecommerce-development", "other"),
    )
    .unwrap();
    let snapshot = folder.inspect().unwrap();
    assert_eq!(snapshot.queries.len(), 2);
    assert_eq!(snapshot.connections.len(), 2);
    assert_eq!(snapshot.files.len(), 5);
    fs::write(
        dir.join(MANIFEST),
        manifest.replace("connection: other", "connection: unknown"),
    )
    .unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Invalid)));
}

#[cfg(unix)]
#[test]
fn links_special_files_and_folder_replacements_are_refused() {
    use std::ffi::CString;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let (tmp, folder) = fixture();
    let file = folder.path().join(QUERY);
    let outside = tmp.path().join("outside.sql");
    fs::write(&outside, "outside").unwrap();
    fs::remove_file(&file).unwrap();
    symlink(&outside, &file).unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Unsafe)));
    fs::remove_file(&file).unwrap();
    fs::hard_link(&outside, &file).unwrap();
    assert!(matches!(folder.inspect(), Err(Error::Unsafe)));
    fs::remove_file(&file).unwrap();
    let fifo = CString::new(file.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(matches!(folder.inspect(), Err(Error::Unsafe)));
    fs::remove_file(&file).unwrap();
    copy_to(folder.path());
    assert!(matches!(
        folder.inspect_with(|| {
            fs::rename(folder.path(), tmp.path().join("old")).unwrap();
            copy_to(folder.path());
        }),
        Err(Error::Changed)
    ));
    assert_ne!(
        folder.identity(),
        Folder::open(folder.path()).unwrap().identity()
    );
    let alias = tmp.path().join("alias");
    symlink(folder.path(), &alias).unwrap();
    assert!(matches!(Folder::open(&alias), Err(Error::Unsafe)));
}

#[test]
fn second_pass_rejects_file_replacement_or_in_place_content_change() {
    let (_tmp, folder) = fixture();
    let file = folder.path().join(QUERY);
    assert!(matches!(
        folder.inspect_with(|| fs::write(&file, "changed").unwrap()),
        Err(Error::Changed)
    ));
    assert!(matches!(
        folder.inspect_with(|| {
            fs::rename(&file, file.with_extension("old")).unwrap();
            fs::write(&file, "changed").unwrap();
        }),
        Err(Error::Changed)
    ));
}

#[cfg(unix)]
#[test]
fn racing_directory_link_cannot_read_an_external_query() {
    use std::os::unix::fs::symlink;
    let (tmp, folder) = fixture();
    let queries = folder.path().join("queries");
    let original = folder.path().join("held");
    let other = tmp.path().join("external");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("monthly-revenue.sql"), "external content").unwrap();
    assert!(matches!(
        folder.inspect_with(|| {
            fs::rename(&queries, &original).unwrap();
            symlink(&other, &queries).unwrap();
        }),
        Err(Error::Changed)
    ));
    assert!(matches!(folder.inspect(), Err(Error::Unsafe)));
    fs::remove_file(&queries).unwrap();
    fs::rename(&original, &queries).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..120 {
                fs::rename(&queries, &original).unwrap();
                symlink(&other, &queries).unwrap();
                std::thread::yield_now();
                fs::remove_file(&queries).unwrap();
                fs::rename(&original, &queries).unwrap();
            }
        });
        for _ in 0..140 {
            if let Ok(snap) = folder.inspect() {
                assert_eq!(snap.fingerprint, REVIEWED);
            }
        }
    });
    assert_eq!(folder.inspect().unwrap().fingerprint, REVIEWED);
}

#[test]
fn scheduled_workspaces_bind_definitions_artifacts_and_connections_to_the_review() {
    let (_tmp, folder) = fixture();
    let root = folder.path();
    let job =
        include_str!("../../../docs/design/workspace-schedules-v1/example/jobs/daily-backup.yaml");
    fs::create_dir(root.join("jobs")).unwrap();
    fs::write(root.join("jobs/daily.yaml"), job).unwrap();
    fs::create_dir(root.join("models")).unwrap();
    fs::write(root.join("models/orders.json"), "{}").unwrap();
    let original = fs::read_to_string(root.join(MANIFEST)).unwrap();
    fs::write(
        root.join(MANIFEST),
        format!("{original}jobs: [jobs/daily.yaml]\nmodels: [models/orders.json]\n"),
    )
    .unwrap();
    let accepted = folder.inspect().unwrap();
    assert_eq!(accepted.jobs[0].schema, "public");
    assert_eq!(accepted.artifacts[0].kind, "model");
    fs::write(root.join("models/orders.json"), "{ }").unwrap();
    assert_ne!(folder.inspect().unwrap().fingerprint, accepted.fingerprint);
    for changed in [
        job.replace("ecommerce-development", "missing"),
        job.replace("dependsOn: [backup]", "dependsOn: [snapshot]"),
        job.replace("archive_toc", "shell"),
        job.replace("0 18", "60 18"),
    ] {
        fs::write(root.join("jobs/daily.yaml"), changed).unwrap();
        assert!(folder.inspect().is_err());
    }
}
