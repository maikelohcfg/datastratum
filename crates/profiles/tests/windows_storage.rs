#![cfg(windows)]

use datastratum_profiles::{Error, ProfileStore};
use std::{fs, path::Path, process::Command};

fn grant_everyone(path: &Path, rights: &str) {
    let icacls = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("icacls.exe");
    let result = Command::new(icacls)
        .arg(path)
        .arg("/grant")
        .arg(format!("*S-1-1-0:{rights}"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "could not configure the fixture ACL"
    );
}

#[test]
fn existing_private_database_reopens_and_an_untrusted_file_acl_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profiles.sqlite");
    drop(ProfileStore::open(&path).unwrap());
    drop(ProfileStore::open(&path).unwrap());
    grant_everyone(&path, "M");
    assert!(matches!(ProfileStore::open(&path), Err(Error::Storage)));
}

#[test]
fn private_database_requires_private_existing_sqlite_sidecars() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profiles.sqlite");
    drop(ProfileStore::open(&path).unwrap());
    for suffix in ["-journal", "-wal", "-shm"] {
        let sidecar = directory.path().join(format!("profiles.sqlite{suffix}"));
        fs::write(&sidecar, []).unwrap();
        grant_everyone(&sidecar, "M");
        assert!(matches!(ProfileStore::open(&path), Err(Error::Storage)));
        assert!(sidecar.exists());
        fs::remove_file(sidecar).unwrap();
    }
    drop(ProfileStore::open(&path).unwrap());
}

#[test]
fn unsafe_directory_or_new_sidecar_permissions_block_initialization() {
    for rights in ["M", "(OI)(IO)M"] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profiles.sqlite");
        grant_everyone(directory.path(), rights);
        assert!(matches!(ProfileStore::open(&path), Err(Error::Storage)));
        assert!(!path.exists());
    }
}

#[test]
fn writable_ancestor_blocks_an_otherwise_private_existing_store() {
    let ancestor = tempfile::tempdir().unwrap();
    let path = ancestor.path().join("private").join("profiles.sqlite");
    drop(ProfileStore::open(&path).unwrap());
    grant_everyone(ancestor.path(), "(DC)");
    assert!(matches!(ProfileStore::open(&path), Err(Error::Storage)));
}
