use super::*;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU8, Ordering},
};

#[derive(Default)]
pub(super) struct Faults {
    pause: Mutex<HashSet<Uuid>>,
    reached: Mutex<HashSet<Uuid>>,
    lose: Mutex<HashSet<Uuid>>,
}
#[allow(dead_code)]
impl PrivateFixtures {
    pub(crate) fn for_test(directory: PathBuf) -> Self {
        Self {
            keys: Arc::new(Keys::simulated()),
            ..Self::new(directory)
        }
    }
    pub(crate) fn pause_publication(&self, id: Uuid) {
        self.faults.pause.lock().unwrap().insert(id);
    }
    pub(crate) fn publication_paused(&self, id: Uuid) -> bool {
        self.faults.reached.lock().unwrap().contains(&id)
    }
    pub(crate) fn resume_publication(&self, id: Uuid) {
        self.faults.pause.lock().unwrap().remove(&id);
    }
    pub(crate) fn lose_publication_ack(&self, id: Uuid) {
        self.faults.lose.lock().unwrap().insert(id);
    }
    pub(super) fn lost_acknowledgement(&self, id: Uuid) -> bool {
        self.faults.lose.lock().unwrap().remove(&id)
    }
    pub(super) async fn wait_before_publication(&self, id: Uuid, flag: &AtomicU8) {
        if !self.faults.pause.lock().unwrap().contains(&id) {
            return;
        }
        self.faults.reached.lock().unwrap().insert(id);
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.faults.pause.lock().unwrap().contains(&id)
            && flag.load(Ordering::Acquire) == 0
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.faults.reached.lock().unwrap().remove(&id);
    }
}

#[test]
fn unfinished_publications_keep_their_own_destination_and_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Store::open(dir.path()).unwrap();
    let second = Store::open(dir.path()).unwrap();
    let new_run = |grant: &str| Record {
        session: Uuid::new_v4().to_string(),
        scope: "selected scoped source".into(),
        path: PathBuf::from(grant),
        grant: grant.to_owned(),
        digest: "expected".into(),
        receipt: FixtureReceipt {
            id: Uuid::new_v4().to_string(),
            phase: FixturePhase::Writing,
            key_label: "Test key".into(),
            destination_name: grant.into(),
            destination_folder: "Output".into(),
            customers: 3,
            orders: 6,
            message: "Preparing".into(),
        },
    };
    let a = new_run("first");
    let b = new_run("second");
    let c = new_run("first");
    let lease = first.lease("writer.lock").unwrap().unwrap();
    first.admit(&a).unwrap();
    assert_eq!(
        second.recovered(a.clone()).unwrap().receipt.phase,
        FixturePhase::Writing
    );
    drop(lease);
    assert_eq!(
        second.recovered(a.clone()).unwrap().receipt.phase,
        FixturePhase::Unverified
    );
    assert!(first.admit(&c).is_err());
    first.admit(&b).unwrap();
    assert_eq!(second.history(&a.scope, None).unwrap().receipts.len(), 2);
    let mut verified = a.clone();
    verified.set(FixturePhase::Verified, "Verified");
    first.save(&verified).unwrap();
    assert_eq!(second.history(&a.scope, None).unwrap().receipts.len(), 1);
    first.admit(&c).unwrap();
    assert!(
        second
            .history("another source", None)
            .unwrap()
            .receipts
            .is_empty()
    );
    for i in 0..38 {
        first.admit(&new_run(&format!("extra-{i}"))).unwrap();
    }
    let page = second.history(&a.scope, None).unwrap();
    assert_eq!(page.receipts.len(), 32);
    let cursor = page.next.unwrap();
    let mut cursor_record = first.get(parse(&cursor).unwrap()).unwrap().unwrap();
    cursor_record.set(FixturePhase::Verified, "Verified");
    first.save(&cursor_record).unwrap();
    let older = second.history(&a.scope, Some(&cursor)).unwrap();
    assert_eq!(older.receipts.len(), 8);
    assert!(older.next.is_none());
    assert!(second.history("wrong source", Some(&cursor)).is_err());
}
