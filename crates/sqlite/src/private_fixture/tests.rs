use super::*;
use std::path::PathBuf;
use tempfile::TempDir;
struct Paths {
    _dir: TempDir,
    file: PathBuf,
    state: PathBuf,
    grant: String,
}
impl Paths {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("private # 100%.sqlite");
        let state = d.path().join("state");
        let grant = Destination::capture(&file, &state)
            .unwrap()
            .grant()
            .unwrap();
        Self {
            grant,
            _dir: d,
            file,
            state,
        }
    }
    fn choose(&self) -> Destination {
        Destination::capture(&self.file, &self.state).unwrap()
    }
}
fn sample(n: u8) -> FixtureRows {
    let reference = format!("{n:064x}");
    FixtureRows {
        customers: vec![FixtureCustomer {
            display_name: format!("Customer {}", &reference[..8]),
            email: format!("{reference}@example.invalid"),
            reference: reference.clone(),
        }],
        orders: vec![FixtureOrder {
            reference: format!("{:064x}", n + 7),
            customer_reference: reference,
            order_date: "2024-02-29".into(),
            total_cents: 9700,
        }],
        more_customers: true,
        more_orders: true,
    }
}
#[test]
fn published_rows_are_reopened_and_occupied_paths_are_preserved() {
    let p = Paths::new();
    let r = sample(1);
    let digest = digest(&r).unwrap();
    let chosen = p.choose();
    let prepared = chosen.prepare(&r).unwrap();
    assert!(!p.file.exists());
    let contender = chosen.prepare(&sample(2)).unwrap();
    prepared.publish().unwrap();
    assert_eq!(contender.publish().unwrap_err().kind, Failure::Occupied);
    verify(&p.file, &p.state, &digest, &p.grant).unwrap();
    let db = Connection::open(&p.file).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    assert!(
        db.execute("INSERT INTO customers SELECT * FROM customers", [])
            .is_err()
    );
    assert!(
        db.execute(
            "INSERT INTO customers SELECT 'replacement',display_name,email FROM customers",
            []
        )
        .is_err()
    );
    assert!(
        db.execute(
            "INSERT INTO orders SELECT 'replacement','absent',placed_on,250 FROM orders",
            []
        )
        .is_err()
    );
    assert!(db.execute("UPDATE orders SET total_cents=1", []).is_err());
    db.execute("UPDATE orders SET total_cents=9711", [])
        .unwrap();
    db.close().unwrap();
    assert_eq!(
        verify(&p.file, &p.state, &digest, &p.grant)
            .unwrap_err()
            .kind,
        Failure::Changed
    );
    assert!(Destination::capture(&p.file, &p.state).is_err());
}
#[test]
fn interrupted_setup_preserves_the_destination_and_schema_is_exact() {
    let p = Paths::new();
    let companion = p.file.with_file_name("another.sqlite-wal");
    assert!(Destination::capture(&companion, &p.state).is_err());
    let chosen = p.choose();
    let r = sample(3);
    let digest = digest(&r).unwrap();
    drop(chosen.prepare(&r).unwrap());
    assert_eq!(fs::read_dir(p.file.parent().unwrap()).unwrap().count(), 0);
    let reserved = chosen.prepare(&r).unwrap();
    fs::write(&p.file, b"already here").unwrap();
    assert_eq!(reserved.publish().unwrap_err().kind, Failure::Occupied);
    assert_eq!(fs::read(&p.file).unwrap(), b"already here");
    fs::remove_file(&p.file).unwrap();
    let db = Connection::open(&p.file).unwrap();
    db.execute_batch(&CUSTOMERS.replace(" NOT NULL UNIQUE", " NOT NULL"))
        .unwrap();
    db.execute_batch(ORDERS).unwrap();
    db.close().unwrap();
    assert_eq!(
        verify(&p.file, &p.state, &digest, &p.grant)
            .unwrap_err()
            .kind,
        Failure::Invalid
    );
    fs::remove_file(&p.file).unwrap();
    p.choose().prepare(&r).unwrap().publish().unwrap();
    fs::write(
        p.file.with_file_name("private # 100%.sqlite-wal"),
        b"sidecar stays",
    )
    .unwrap();
    assert_eq!(
        verify(&p.file, &p.state, &digest, &p.grant)
            .unwrap_err()
            .kind,
        Failure::Changed
    );
    let missing = p.file.with_file_name("no such file");
    assert_eq!(
        verify(&missing, &p.state, &digest, &p.grant)
            .unwrap_err()
            .kind,
        Failure::Missing
    );
}
#[test]
fn empty_and_bounded_outputs_are_checked_against_the_actual_file() {
    let p = Paths::new();
    let mut r = sample(4);
    r.customers.clear();
    r.orders.clear();
    let d = digest(&r).unwrap();
    p.choose().prepare(&r).unwrap().publish().unwrap();
    verify(&p.file, &p.state, &d, &p.grant).unwrap();
    let db = Connection::open(&p.file).unwrap();
    db.execute_batch("CREATE VIEW fake AS SELECT 1;").unwrap();
    db.close().unwrap();
    assert!(verify(&p.file, &p.state, &d, &p.grant).is_err());
    let mut long = sample(5);
    long.customers[0].email = "x".repeat(100_000);
    assert!(digest(&long).is_err());
}
#[cfg(unix)]
#[test]
fn swapped_parent_symlink_and_hard_link_fail_closed() {
    use std::os::unix::fs::symlink;
    let p = Paths::new();
    let folder = p.file.with_file_name("output");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("file");
    let r = sample(6);
    let d = digest(&r).unwrap();
    let stage = Destination::capture(&path, &p.state)
        .unwrap()
        .prepare(&r)
        .unwrap();
    let moved = p.file.with_file_name("moved");
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    assert_eq!(stage.publish().unwrap_err().kind, Failure::Changed);
    assert!(!path.exists());
    assert_eq!(fs::read_dir(moved).unwrap().count(), 0);
    p.choose().prepare(&r).unwrap().publish().unwrap();
    let alias = folder.join("link");
    symlink(&p.file, &alias).unwrap();
    assert!(verify(&alias, &p.state, &d, &p.grant).is_err());
    fs::hard_link(&p.file, folder.join("copy")).unwrap();
    assert!(verify(&p.file, &p.state, &d, &p.grant).is_err());
}

#[test]
fn matching_copy_in_a_replacement_parent_cannot_recover_the_original_grant() {
    let p = Paths::new();
    let folder = p.file.with_file_name("selected");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("output.sqlite");
    let rows = sample(7);
    let digest = digest(&rows).unwrap();
    let selected = Destination::capture(&path, &p.state).unwrap();
    let grant = selected.grant().unwrap();
    selected.prepare(&rows).unwrap().publish().unwrap();
    drop(selected);
    let moved = folder.with_file_name("original");
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::copy(moved.join("output.sqlite"), &path).unwrap();
    assert_eq!(
        verify(&path, &p.state, &digest, &grant).unwrap_err().kind,
        Failure::Changed
    );
}
