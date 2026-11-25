#![cfg(feature = "fixtures")]

use datastratum_activity::{Actor, Journal};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_application::{Activity, Error as ApplicationError, MetadataSession};
use rusqlite::{Connection, OpenFlags};
use std::env;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(15);

fn command(state: &Path, profile: Uuid) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_datastratum"));
    command
        .arg("--state-dir")
        .arg(state)
        .args([
            "--connection-id",
            &profile.to_string(),
            "--fixture",
            "connections",
            "test",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

// Pass through the real fixture authentication. After the first ReadyForQuery
// frame, hold its next response so a read is deterministically in progress.
// This proxy is private to one test process and leaves the fixture untouched.
fn relay(listener: TcpListener, resume: Receiver<bool>) -> io::Result<()> {
    let deadline = Instant::now() + WAIT;
    listener.set_nonblocking(true)?;
    let mut client = loop {
        match listener.accept() {
            Ok((client, _)) => break client,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    };
    // BSD can inherit O_NONBLOCK on accept. The relay threads use blocking I/O.
    client.set_nonblocking(false)?;
    let address: IpAddr = env::var("PGHOST").unwrap().parse().unwrap();
    assert!(address.is_loopback());
    let port = env::var("PGPORT").unwrap().parse::<u16>().unwrap();
    let mut server = TcpStream::connect_timeout(&(address, port).into(), WAIT)?;
    server.set_read_timeout(Some(WAIT))?;
    client.set_read_timeout(Some(WAIT))?;
    let mut requests = client.try_clone()?;
    let mut upstream = server.try_clone()?;
    let sender = thread::spawn(move || {
        let _ = io::copy(&mut requests, &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    });
    loop {
        let mut header = [0; 5];
        server.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[1..].try_into().unwrap());
        if !(4..=1_048_576).contains(&length) {
            return Err(io::Error::other("invalid fixture login frame"));
        }
        client.write_all(&header)?;
        let size = u64::from(length - 4);
        if io::copy(&mut (&mut server).take(size), &mut client)? != size {
            return Err(io::Error::other("incomplete fixture login"));
        }
        if header[0] == b'Z' {
            break;
        }
    }
    if resume.recv_timeout(WAIT).unwrap_or(false) {
        let _ = io::copy(&mut server, &mut client);
    }
    let _ = client.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    let _ = sender.join();
    Ok(())
}

struct GatedCli {
    child: Option<Child>,
    resume: Sender<bool>,
    worker: Option<thread::JoinHandle<io::Result<()>>>,
}

impl GatedCli {
    fn start(state: &Path, profile: Uuid) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (resume, rx) = mpsc::channel();
        let child = command(state, profile)
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", port.to_string())
            .spawn()
            .unwrap();
        let worker = thread::spawn(move || relay(listener, rx));
        Self {
            child: Some(child),
            resume,
            worker: Some(worker),
        }
    }

    fn finish(mut self, deliver: bool) -> Output {
        self.resume.send(deliver).unwrap();
        let output = self.child.take().unwrap().wait_with_output().unwrap();
        self.worker.take().unwrap().join().unwrap().unwrap();
        output
    }
}

impl Drop for GatedCli {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = self.resume.send(false);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn wait_running(cli: &mut GatedCli, file: &Path, profile: Uuid) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        if cli.child.as_mut().unwrap().try_wait().unwrap().is_some() {
            let output = cli.child.take().unwrap().wait_with_output().unwrap();
            panic!(
                "fixture CLI exited before the query: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        if let Ok(db) = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
            && let Ok(id) = db.query_row(
                "SELECT id FROM operation WHERE connection_id=?1 AND state='running'",
                [profile.to_string()],
                |row| row.get(0),
            )
        {
            return id;
        }
        assert!(
            Instant::now() < deadline,
            "fixture CLI did not start its audited operation"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn states(db: &Connection, id: &str) -> Vec<String> {
    db.prepare("SELECT state FROM event WHERE operation_id=?1 ORDER BY seq")
        .unwrap()
        .query_map([id], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
#[ignore = "requires the DataStratum PostgreSQL reader fixture"]
fn killing_one_cli_recovers_only_its_operation_on_the_next_real_cli_open() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("activity.sqlite");
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let mut interrupted = GatedCli::start(state.path(), first);
    let mut survivor = GatedCli::start(state.path(), second);
    let interrupted_id = wait_running(&mut interrupted, &file, first);
    let survivor_id = wait_running(&mut survivor, &file, second);
    drop(interrupted);

    let db = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(states(&db, &interrupted_id), ["queued", "running"]);
    let reopened = command(state.path(), Uuid::new_v4()).output().unwrap();
    assert!(
        reopened.status.success(),
        "{}",
        String::from_utf8_lossy(&reopened.stderr)
    );
    assert_eq!(
        states(&db, &interrupted_id),
        ["queued", "running", "outcome_unknown"]
    );
    assert_eq!(states(&db, &survivor_id), ["queued", "running"]);
    assert!(survivor.finish(true).status.success());
    assert_eq!(
        states(&db, &survivor_id),
        ["queued", "running", "completed"]
    );
    drop(Journal::open(&file).unwrap());
    assert_eq!(states(&db, &interrupted_id).len(), 3);
}

#[test]
#[ignore = "requires the DataStratum PostgreSQL reader fixture"]
fn terminal_journal_failure_preserves_the_database_error_and_recovers_after_reopen() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("activity.sqlite");
    let profile = Uuid::new_v4();
    let mut cli = GatedCli::start(state.path(), profile);
    let id = wait_running(&mut cli, &file, profile);
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_terminal BEFORE INSERT ON event
        WHEN NEW.state IN ('failed','outcome_unknown','completed')
        BEGIN SELECT RAISE(ABORT,'synthetic journal failure'); END;",
    )
    .unwrap();
    let output = cli.finish(false);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("connection or TLS negotiation failed"),
        "{message}"
    );
    assert!(message.contains("audit write also failed"));
    assert!(!message.contains("synthetic journal failure"));
    assert_eq!(states(&db, &id), ["queued", "running"]);
    db.execute_batch("DROP TRIGGER fail_terminal").unwrap();
    assert!(
        command(state.path(), Uuid::new_v4())
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(states(&db, &id), ["queued", "running", "outcome_unknown"]);
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL reader fixture"]
async fn orderly_close_retries_a_known_completion_after_a_transient_audit_failure() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("activity.sqlite");
    let journal = Journal::open(&file).unwrap();
    let (native, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    let profile = Uuid::new_v4();
    let mut session = MetadataSession::new(native, profile, 1, Activity::new(journal))
        .await
        .unwrap();
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_once BEFORE INSERT ON event WHEN NEW.state='completed'
        BEGIN SELECT RAISE(ABORT,'synthetic journal failure'); END;",
    )
    .unwrap();
    assert!(matches!(
        session.list(Actor::Cli, "public", None, 2).await,
        Err(ApplicationError::FinalAudit)
    ));
    let id: String = db
        .query_row(
            "SELECT id FROM operation WHERE connection_id=?1",
            [profile.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(states(&db, &id), ["queued", "running"]);
    db.execute_batch("DROP TRIGGER fail_once").unwrap();
    session.close().await.unwrap();
    assert_eq!(states(&db, &id), ["queued", "running", "completed"]);
}
