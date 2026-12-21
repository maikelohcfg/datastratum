//! A TCP proxy to the fixture whose connections can be silenced, as a network that stops
//! delivering does: once silenced, what either side sends is read and dropped. When one
//! side closes its connection, the proxy closes the other.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{
    TcpListener, TcpStream,
    tcp::{OwnedReadHalf, OwnedWriteHalf},
};

pub struct Silent {
    pub port: u16,
    silent: Arc<AtomicBool>,
}

impl Silent {
    pub async fn start(fixture_port: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let silent = Arc::new(AtomicBool::new(false));
        let flag = silent.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(upstream) = TcpStream::connect(("127.0.0.1", fixture_port)).await else {
                    continue;
                };
                let (from_client, to_client) = client.into_split();
                let (from_server, to_server) = upstream.into_split();
                tokio::spawn(pump(from_client, to_server, flag.clone()));
                tokio::spawn(pump(from_server, to_client, flag.clone()));
            }
        });
        Self { port, silent }
    }

    /// Silence every connection, those open now and those opened later.
    pub fn silence(&self) {
        self.silent.store(true, Ordering::Release);
    }
}

async fn pump(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, silent: Arc<AtomicBool>) {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match from.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if !silent.load(Ordering::Acquire) && to.write_all(&buffer[..n]).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown().await;
}
