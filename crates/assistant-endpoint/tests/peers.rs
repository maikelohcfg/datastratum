//! Rejections of the peer-owner check, with a substitute check. The native check is
//! exercised by every other test and by the two-user Linux container run.
#![cfg(feature = "peer-fixture")]
mod common;
use common::*;
use datastratum_assistant_endpoint::*;
use std::{io, net::SocketAddr, sync::Arc};

struct Fixed(io::Result<bool>);
impl PeerCheck for Fixed {
    fn owned_by_current_user(&self, _: SocketAddr, _: SocketAddr) -> io::Result<bool> {
        match &self.0 {
            Ok(b) => Ok(*b),
            Err(_) => Err(io::Error::other("lookup failed")),
        }
    }
}

async fn with(check: Fixed) -> Endpoint {
    start_with_peers(
        Options::new(0),
        Arc::new(TestBroker::default()),
        Arc::new(MemoryStore::default()),
        Arc::new(check),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn another_users_connection_is_closed_unread() {
    for check in [Fixed(Ok(false)), Fixed(Err(io::Error::other("x")))] {
        let e = with(check).await;
        let host = format!("127.0.0.1:{}", e.address().port());
        let r = raw(
            e.address(),
            format!("GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await;
        assert!(r.is_none(), "a rejected peer received a response");
    }
}
