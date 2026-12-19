//! How DuckDB 1.4.2 handles an interrupt that lands outside a query, and a read
//! interrupted while it runs.
use crate::engine::Engine;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The interrupt helper signals every few milliseconds while the flag is set. One that
/// lands after the statement has finished must not fail the next statement.
#[test]
fn an_interrupt_between_statements_does_not_reach_the_next_one() {
    let engine = Engine::open(None).unwrap();
    let requested = AtomicBool::new(true);
    engine.interruptible(&requested, || std::thread::sleep(Duration::from_millis(40)));
    engine.execute("SELECT 1").unwrap();
    engine.execute("BEGIN TRANSACTION READ ONLY").unwrap();
    engine.execute("ROLLBACK").unwrap();
}

/// A read stopped in mid-run ends its transaction, so the connection takes the next one.
#[test]
fn a_read_interrupted_while_it_runs_leaves_no_transaction_open() {
    let engine = Engine::open(None).unwrap();
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let read = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(150));
            cancel.store(true, Ordering::Release);
        });
        engine.read_cancellable(&cancel, || {
            engine.execute("SELECT count(*) FROM range(100000000000) a WHERE a.range % 7 = 3")
        })
    });
    let error = read.unwrap_err();
    assert_eq!(error.kind, crate::Kind::Limit, "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
    // Still inside a transaction, BEGIN would fail.
    engine.execute("BEGIN TRANSACTION READ ONLY").unwrap();
    engine.execute("ROLLBACK").unwrap();
    engine.execute("SELECT 1").unwrap();
}
