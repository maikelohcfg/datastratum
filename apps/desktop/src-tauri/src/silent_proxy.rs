//! Tests: a TCP proxy to a database fixture whose connections can be silenced, as a network
//! that stopped delivering would. Silenced, a connection reads and drops what either side
//! sends; it ends when either side closes it.
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub(crate) struct SilentProxy {
    pub(crate) port: u16,
    open: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl SilentProxy {
    /// Listen on a free loopback port and forward each connection to `upstream`.
    pub(crate) fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let open: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::default();
        let list = Arc::clone(&open);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(server) = TcpStream::connect(upstream) else {
                    continue;
                };
                let silent = Arc::new(AtomicBool::new(false));
                list.lock().unwrap().push(Arc::clone(&silent));
                pump(
                    client.try_clone().unwrap(),
                    server.try_clone().unwrap(),
                    &silent,
                );
                pump(server, client, &silent);
            }
        });
        Self { port, open }
    }

    /// Silence every connection open now. Later connections are forwarded.
    pub(crate) fn silence(&self) {
        self.silence_from(0);
    }

    /// How many connections were opened so far.
    pub(crate) fn opened(&self) -> usize {
        self.open.lock().unwrap().len()
    }

    /// Silence the connections opened after the first `first`.
    pub(crate) fn silence_from(&self, first: usize) {
        for silent in self.open.lock().unwrap().iter().skip(first) {
            silent.store(true, Ordering::SeqCst);
        }
    }
}

fn pump(mut from: TcpStream, mut to: TcpStream, silent: &Arc<AtomicBool>) {
    let silent = Arc::clone(silent);
    thread::spawn(move || {
        let mut buffer = [0u8; 16 * 1024];
        loop {
            match from.read(&mut buffer) {
                Ok(0) | Err(_) => {
                    let _ = to.shutdown(Shutdown::Both);
                    return;
                }
                Ok(n) if !silent.load(Ordering::SeqCst) => {
                    if to.write_all(&buffer[..n]).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
            }
        }
    });
}
