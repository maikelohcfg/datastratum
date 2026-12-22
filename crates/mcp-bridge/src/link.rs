//! How the MCP server reaches the desktop: the desktop's private socket for a STDIO
//! bridge process, or, inside the desktop, a socket pair served by the desktop's own
//! broker for an assistant trusted through the loopback endpoint (ADR 0027).
#[cfg(unix)]
use crate::crypto;
use crate::{Broker, Endpoint, Trusted, local::ClientSocket};
use std::{io, sync::Arc};

#[cfg(unix)]
type Connect = dyn Fn() -> io::Result<ClientSocket> + Send + Sync;

#[derive(Clone)]
pub struct Link(Kind);

#[derive(Clone)]
enum Kind {
    Socket(Endpoint),
    #[cfg(unix)]
    InProcess(Arc<Connect>),
}

impl From<Endpoint> for Link {
    fn from(endpoint: Endpoint) -> Self {
        Self(Kind::Socket(endpoint))
    }
}

impl Link {
    /// True for a link run inside the desktop, which must never open a window.
    pub(crate) fn in_process(&self) -> bool {
        !matches!(self.0, Kind::Socket(_))
    }
    pub(crate) async fn connect(&self) -> io::Result<ClientSocket> {
        match &self.0 {
            Kind::Socket(endpoint) => endpoint.connect().await,
            #[cfg(unix)]
            Kind::InProcess(connect) => connect(),
        }
    }

    /// A link for one trusted family inside the desktop. Each connection is a socket
    /// pair: the desktop end runs the same signed handshake and session loop as the
    /// private socket, and admits the peer through `Broker::opened_trusted` with this
    /// family. Nothing on the wire can choose the family. Must be used inside a Tokio
    /// runtime.
    #[cfg(unix)]
    pub fn trusted<B: Broker>(broker: Arc<B>, trusted: Trusted) -> io::Result<Self> {
        let key = Arc::new(crypto::key()?);
        Ok(Self(Kind::InProcess(Arc::new(move || {
            let (client, server) = tokio::net::UnixStream::pair()?;
            let broker = broker.clone();
            let key = key.clone();
            let trusted = trusted.clone();
            tokio::spawn(async move {
                let _ = crate::handle(server, broker.as_ref(), &key, Some(&trusted)).await;
            });
            Ok(client)
        }))))
    }

    /// Windows has no trusted link: ADR 0027 keeps assistant sign-in unavailable there, so
    /// the endpoint never starts and any request for a link fails.
    #[cfg(not(unix))]
    pub fn trusted<B: Broker>(_broker: Arc<B>, _trusted: Trusted) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "assistant sign-in is not available on this platform",
        ))
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::{Challenge, Denial, Describe, Pairing, Peer, Pending};
    use std::sync::Mutex;

    pub(crate) fn fixture() -> Trusted {
        Trusted {
            family: "family-1".into(),
            session: "session-1".into(),
            name: "Signed in".into(),
        }
    }

    #[derive(Default)]
    pub(crate) struct Desk {
        pub opened: Mutex<usize>,
        pub trusted: Mutex<Vec<(String, String)>>,
        pub closed: Mutex<Vec<String>>,
        pub refuse: bool,
        /// SQL results confirmed as delivered.
        pub flushed: Mutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl Broker for Desk {
        fn opened(&self, _peer: &Peer) -> Result<Pairing, Denial> {
            *self.opened.lock().unwrap() += 1;
            Ok(Pairing::Unpaired)
        }
        fn opened_trusted(&self, peer: &Peer, trusted: &Trusted) -> Result<Pairing, Denial> {
            if self.refuse {
                return Err(Denial::new("permission_denied"));
            }
            self.trusted
                .lock()
                .unwrap()
                .push((peer.label.clone(), trusted.family.clone()));
            Ok(Pairing::Resumed)
        }
        fn closed(&self, session: &str) {
            self.closed.lock().unwrap().push(session.into());
        }
        fn check_session(&self, _session: &str) -> Result<(), Denial> {
            Ok(())
        }
        /// Releases the requested result, which is spent once delivered.
        async fn sql(&self, _: &str, request: crate::SqlTool) -> Result<String, Denial> {
            let crate::SqlTool::Result { result } = request else {
                return Err(Denial::new("permission_denied"));
            };
            Ok(serde_json::json!({"status":"released","result":result,"rows":[]}).to_string())
        }
        fn sql_flushed(&self, _: &str, result: &str) -> Result<(), Denial> {
            self.flushed.lock().unwrap().push(result.into());
            Ok(())
        }
        async fn describe(&self, _: &str, _: Describe) -> Result<Pending, Denial> {
            Err(Denial::new("permission_denied"))
        }
        async fn deliver(
            &self,
            _: &str,
            _: Pending,
            _: &mut (dyn for<'col> FnMut(&'col [crate::Column]) -> bool + Send),
        ) -> Result<(), Denial> {
            Err(Denial::new("permission_denied"))
        }
    }

    #[tokio::test]
    async fn a_trusted_link_admits_only_its_family_and_closes_with_the_client() {
        let desk = Arc::new(Desk::default());
        let link = Link::trusted(desk.clone(), fixture()).unwrap();
        let (client, pairing) = Challenge::begin_with(&link, "Codex".into(), None)
            .await
            .unwrap()
            .prove(None)
            .await
            .unwrap();
        assert!(matches!(pairing, Pairing::Resumed));
        assert_eq!(*desk.opened.lock().unwrap(), 0);
        assert_eq!(
            *desk.trusted.lock().unwrap(),
            [("Codex".to_owned(), "family-1".to_owned())]
        );
        drop(client);
        for _ in 0..100 {
            if !desk.closed.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(desk.closed.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_refused_trusted_session_gets_no_link() {
        let desk = Arc::new(Desk {
            refuse: true,
            ..Desk::default()
        });
        let link = Link::trusted(desk.clone(), fixture()).unwrap();
        let proved = Challenge::begin_with(&link, "Codex".into(), None)
            .await
            .unwrap()
            .prove(None)
            .await;
        assert!(proved.is_err());
        assert_eq!(*desk.opened.lock().unwrap(), 0);
    }
}
