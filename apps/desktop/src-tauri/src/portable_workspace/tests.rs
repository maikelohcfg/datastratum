use super::*;
use std::fs;

const QUERY: &str = "queries/monthly.sql";
fn example(root: &Path) {
    fs::create_dir_all(root.join("queries")).unwrap();
    fs::create_dir_all(root.join("connections")).unwrap();
    fs::write(root.join("datastratum.yaml"),
        "version: 1\nname: Example\nconnections: [connections/dev.yaml]\nqueries: [{path: queries/monthly.sql, connection: example-dev}]\n").unwrap();
    fs::write(
        root.join("connections/dev.yaml"),
        "version: 1\nid: example-dev\ndriver: postgresql\nenvironment: development\n",
    )
    .unwrap();
    fs::write(root.join(QUERY), "SELECT 'private fixture sql 1357';\r\n").unwrap();
}
fn load(host: &PortableWorkspace, root: &Path) -> (String, String) {
    let folder = Arc::new(Folder::open(root).unwrap());
    let snapshot = folder.inspect().unwrap();
    let fingerprint = snapshot.fingerprint.clone();
    let id = Uuid::new_v4().to_string();
    host.inspection(|s| {
        s.active = Some(Active {
            id: id.clone(),
            path: root.into(),
            folder: Some(folder),
            snapshot: Some(snapshot),
            problem: None,
            generation: 0,
        });
        Ok(())
    })
    .unwrap();
    (id, fingerprint)
}
fn profile() -> PortableProfile {
    PortableProfile {
        id: Uuid::new_v4().to_string(),
        name: "Local billing fixture".into(),
        revision: 3,
        database: "local-only-database".into(),
        environment: "development".into(),
        driver: "postgresql".into(),
    }
}
#[test]
fn device_decisions_survive_restart_and_never_travel_with_copied_workspace() {
    let fixture = tempfile::tempdir().unwrap();
    let state = fixture.path().join("state");
    let first = fixture.path().join("first");
    let copy = fixture.path().join("copy");
    example(&first);
    example(&copy);
    let host = PortableWorkspace::new(state.clone());
    let (id, hash) = load(&host, &first);
    let profile = profile();
    host.access(|s| {
        assert!(!s.view(&id)?.trusted);
        let folder = s.active(&id)?.folder.as_ref().unwrap();
        s.overlay()?
            .map(folder.identity(), "example-dev", &profile)?;
        assert!(s.bound(&id, &hash, "example-dev").is_err());
        s.overlay()?.trust(folder.identity(), &hash)?;
        assert_eq!(s.bound(&id, &hash, "example-dev")?, profile);
        Ok(())
    })
    .unwrap();
    drop(host);
    let resumed = PortableWorkspace::new(state.clone());
    let (fresh, fingerprint) = load(&resumed, &first);
    assert_eq!(fingerprint, hash);
    resumed
        .access(|s| {
            assert!(s.view(&fresh)?.trusted);
            assert_eq!(s.bound(&fresh, &hash, "example-dev")?, profile);
            Ok(())
        })
        .unwrap();
    let (other, same) = load(&resumed, &copy);
    assert_eq!(same, hash);
    resumed
        .access(|s| {
            let view = s.view(&other)?;
            assert!(!view.trusted && !view.changed && view.references[0].mapping.is_none());
            assert!(s.checked(&fresh, &hash, true).is_err());
            Ok(())
        })
        .unwrap();
    let data = fs::read(state.join("portable-workspaces/overlays.sqlite")).unwrap();
    assert!(
        !data
            .windows(b"private fixture sql 1357".len())
            .any(|s| s == b"private fixture sql 1357")
    );
    let shared = fs::read_to_string(first.join("connections/dev.yaml")).unwrap();
    assert!(!shared.contains(&profile.id) && !shared.contains(&profile.database));
}
#[test]
fn observed_changes_retire_trust_even_after_byte_restoration() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("workspace");
    example(&root);
    let host = PortableWorkspace::new(fixture.path().join("private"));
    let (id, hash) = load(&host, &root);
    let path = root.join(QUERY);
    let original = fs::read(&path).unwrap();
    host.access(|s| {
        let f = s.active(&id)?.folder.as_ref().unwrap();
        s.overlay()?.trust(f.identity(), &hash)
    })
    .unwrap();
    fs::write(&path, "SELECT 42;").unwrap();
    host.access(|s| {
        s.refresh(&id)?;
        let view = s.view(&id)?;
        assert!(view.changed && !view.trusted);
        assert_ne!(hash, view.fingerprint);
        assert!(s.checked(&id, &hash, false).is_err());
        Ok(())
    })
    .unwrap();
    fs::write(&path, original).unwrap();
    host.access(|s| {
        s.refresh(&id)?;
        assert_eq!(s.view(&id)?.fingerprint, hash);
        assert!(s.view(&id)?.changed);
        assert!(s.checked(&id, &hash, true).is_err());
        let f = s.active(&id)?.folder.as_ref().unwrap();
        s.overlay()?.trust(f.identity(), &hash)?;
        s.overlay()?.forget(f.identity())?;
        assert!(!s.view(&id)?.trusted);
        Ok(())
    })
    .unwrap();
}

#[test]
fn second_desktop_can_inspect_files_while_another_instance_owns_private_authority() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("workspace");
    let private = fixture.path().join("private");
    example(&root);
    let owner = PortableWorkspace::new(private.clone());
    let (id, fingerprint) = load(&owner, &root);
    owner
        .access(|s| {
            let folder = s.active(&id)?.folder.as_ref().ok_or(STALE)?;
            s.overlay()?.trust(folder.identity(), &fingerprint)
        })
        .unwrap();
    let second = PortableWorkspace::new(private);
    let (other, hash) = load(&second, &root);
    assert_eq!(hash, fingerprint);
    second
        .inspection(|s| {
            s.refresh(&other)?;
            let view = s.view(&other)?;
            assert!(!view.trusted && view.trust_problem.is_some());
            assert!(
                view.files
                    .iter()
                    .any(|f| f.path == QUERY && f.contents.ends_with("\r\n"))
            );
            assert!(s.checked(&other, &hash, true).is_err());
            Ok(())
        })
        .unwrap();
    assert!(second.access(|_| Ok(())).is_err());
    drop(owner);
    second
        .access(|s| {
            assert!(s.checked(&other, &hash, true).is_ok());
            Ok(())
        })
        .unwrap();
}

#[test]
fn failed_forget_denies_authority_until_local_retirement_persists() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("workspace");
    example(&root);
    let host = PortableWorkspace::new(fixture.path().join("private"));
    let (id, hash) = load(&host, &root);
    host.access(|s| {
        let key = s
            .active(&id)?
            .folder
            .as_ref()
            .unwrap()
            .identity()
            .to_owned();
        s.overlay()?.trust(&key, &hash)?;
        s.overlay()?.read_only_for_fixture(true);
        assert!(s.retire_trust(&key, TrustChange::Forget).is_err());
        Ok(())
    })
    .unwrap();
    assert!(
        host.access(|s| s.checked(&id, &hash, true).map(|_| ()))
            .is_err()
    );
    host.inspection(|s| {
        let view = s.view(&id)?;
        assert!(!view.trusted && view.trust_problem.is_some());
        s.overlay()?.read_only_for_fixture(false);
        Ok(())
    })
    .unwrap();
    host.access(|s| {
        assert!(s.checked(&id, &hash, true).is_err());
        assert!(!s.view(&id)?.trusted);
        Ok(())
    })
    .unwrap();
}
