//! A routed SQL Server session uses only its private channel.
#![cfg(unix)]
use datastratum_sqlserver::{Connect, Kind, Session};
use datastratum_ssh::{Channel, Route};
use std::{
    io,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

/// A route whose channel ends before the server answers, as when a bastion
/// drops the forward.
#[derive(Default)]
struct Ended(AtomicUsize);

impl Route for Ended {
    fn open(&self) -> io::Result<Channel> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let child = tokio::process::Command::new("true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Channel::from_child(child)
    }
    fn owns_utility_socket(&self, _: u32, _: u16, _: u16) -> bool {
        false
    }
}

fn input() -> Connect {
    Connect {
        // Never resolvable: a direct dial cannot reach anything.
        host: "sqlserver.invalid".into(),
        port: 1433,
        database: "app".into(),
        user: "reader".into(),
        password: "not-used".into(),
        ca_pem: None,
    }
}

#[tokio::test]
async fn a_routed_session_opens_one_channel_and_reports_a_lost_route_as_a_connection_failure() {
    let route = Arc::new(Ended::default());
    let error = match Session::connect_via(input(), Some(route.clone())).await {
        Ok(_) => panic!("an ended channel produced a session"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Connection);
    assert!(!error.may_have_effects);
    assert_eq!(route.0.load(Ordering::SeqCst), 1);
}
