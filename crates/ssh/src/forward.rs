//! An owned IPv4 loopback listener for drivers that can only dial TCP.
//!
//! Every accepted socket must belong to this process. Each one receives its
//! own SSH channel to the route's single endpoint. In SOCKS5 mode the driver
//! must also present this forward's random credential and request exactly the
//! profile's logical database host and port, so a driver that discovers other
//! servers cannot reach them through the bastion. Dropping the forward closes
//! the listener and ends every channel it opened.
use crate::{Channel, Route};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use zeroize::Zeroizing;

/// Concurrent channels a single database session may hold open.
const MAX_CHANNELS: usize = 32;
/// Sockets whose ownership is still being checked. Checks are short, and
/// they never hold a channel permit.
const MAX_CHECKS: usize = 256;
const HANDSHAKE: Duration = Duration::from_secs(5);
const SOCKS_USER: &str = "datastratum";

/// Listeners whose accept loop is still alive in this process.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// The number of forward listeners still open in this process. A listener
/// closes, with every channel it opened, when its [`Forward`] is dropped.
pub fn live_forwards() -> usize {
    LIVE.load(Ordering::Acquire)
}

/// Held by the accept loop, so the count falls only once the listener and
/// its relays have actually been dropped.
struct Alive;

impl Alive {
    fn new() -> Self {
        LIVE.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Default)]
struct Counters {
    open: AtomicUsize,
    opened: AtomicUsize,
    refused: AtomicUsize,
}

/// Observations for diagnostics and tests. No addresses or secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardStats {
    /// Channels currently carrying a connection.
    pub open: usize,
    /// Channels opened since the forward started.
    pub opened: usize,
    /// Sockets refused before any channel was opened.
    pub refused: usize,
}

struct Socks {
    host: String,
    port: u16,
    password: Zeroizing<String>,
}

pub struct Forward {
    address: SocketAddr,
    socks: Option<Arc<Socks>>,
    counters: Arc<Counters>,
    task: JoinHandle<()>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        // Aborting the accept loop drops its JoinSet, which aborts every
        // relay. Each relay owns its OpenSSH child with kill-on-drop.
        self.task.abort();
    }
}

impl Forward {
    /// Forward each admitted connection verbatim to the route's endpoint.
    pub async fn plain(route: Arc<dyn Route>) -> io::Result<Self> {
        Self::start(route, None).await
    }

    /// Accept SOCKS5 CONNECT requests for exactly `host`:`port`. The host is
    /// compared with the canonical spelling the caller gives to the driver.
    pub async fn socks5(route: Arc<dyn Route>, host: &str, port: u16) -> io::Result<Self> {
        if host.is_empty() || host.len() > 255 || port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid forwarded endpoint.",
            ));
        }
        let password = Zeroizing::new(format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ));
        let socks = Socks {
            host: host.to_ascii_lowercase(),
            port,
            password,
        };
        Self::start(route, Some(Arc::new(socks))).await
    }

    async fn start(route: Arc<dyn Route>, socks: Option<Arc<Socks>>) -> io::Result<Self> {
        let listener = loopback_listener()?;
        let address = listener.local_addr()?;
        let counters = Arc::new(Counters::default());
        let task = tokio::spawn(accept(
            Alive::new(),
            listener,
            route,
            socks.clone(),
            counters.clone(),
        ));
        Ok(Self {
            address,
            socks,
            counters,
            task,
        })
    }

    /// The loopback address the driver must dial.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The SOCKS5 username and password for this forward, if it is a proxy.
    pub fn socks5_credentials(&self) -> Option<(String, String)> {
        self.socks
            .as_ref()
            .map(|s| (SOCKS_USER.to_owned(), s.password.as_str().to_owned()))
    }

    pub fn stats(&self) -> ForwardStats {
        ForwardStats {
            open: self.counters.open.load(Ordering::Acquire),
            opened: self.counters.opened.load(Ordering::Acquire),
            refused: self.counters.refused.load(Ordering::Acquire),
        }
    }
}

/// Bind an ephemeral IPv4 loopback port that no other socket can share.
/// Windows lets a later `SO_REUSEADDR` bind take over a port unless the
/// owner asks for exclusive use. Other platforms already refuse that bind.
fn loopback_listener() -> io::Result<TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    #[cfg(windows)]
    exclusive(&socket)?;
    socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    socket.listen(1024)
}

#[cfg(windows)]
fn exclusive(socket: &tokio::net::TcpSocket) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};
    let enabled: i32 = 1;
    // SAFETY: the socket handle is open for this call and the option value
    // points to a live i32 of the stated length.
    let status = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&enabled as *const i32).cast(),
            std::mem::size_of::<i32>() as i32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

async fn accept(
    _alive: Alive,
    listener: TcpListener,
    route: Arc<dyn Route>,
    socks: Option<Arc<Socks>>,
    counters: Arc<Counters>,
) {
    let permits = Arc::new(Semaphore::new(MAX_CHANNELS));
    let checks = Arc::new(Semaphore::new(MAX_CHECKS));
    let mut relays = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            Some(_) = relays.join_next(), if !relays.is_empty() => continue,
        };
        let Ok((socket, peer)) = accepted else {
            // Transient accept failures (for example descriptor exhaustion)
            // must not spin. The listener stays owned by this forward.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(check) = checks.clone().try_acquire_owned() else {
            counters.refused.fetch_add(1, Ordering::AcqRel);
            continue;
        };
        let (route, socks, counters) = (route.clone(), socks.clone(), counters.clone());
        let permits = permits.clone();
        let local = listener.local_addr().ok();
        relays.spawn(async move {
            // Another local process must not be able to hold channel
            // permits, so a socket proves its owner before taking one.
            let owned = admitted(peer, local, &route).await;
            drop(check);
            let permit = owned.and_then(|()| permits.try_acquire_owned().map_err(|_| Refused));
            let Ok(_permit) = permit else {
                counters.refused.fetch_add(1, Ordering::AcqRel);
                return;
            };
            if relay(socket, route, socks, &counters).await.is_err() {
                counters.refused.fetch_add(1, Ordering::AcqRel);
            }
        });
    }
}

struct Refused;

async fn admitted(
    peer: SocketAddr,
    local: Option<SocketAddr>,
    route: &Arc<dyn Route>,
) -> Result<(), Refused> {
    let local = local.ok_or(Refused)?;
    if peer.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) || local.ip() != peer.ip() {
        return Err(Refused);
    }
    let route = route.clone();
    let (client, server) = (peer.port(), local.port());
    tokio::task::spawn_blocking(move || route.owns_local_socket(client, server))
        .await
        .ok()
        .filter(|owned| *owned)
        .map(|_| ())
        .ok_or(Refused)
}

async fn relay(
    mut socket: TcpStream,
    route: Arc<dyn Route>,
    socks: Option<Arc<Socks>>,
    counters: &Counters,
) -> Result<(), Refused> {
    if let Some(socks) = &socks {
        timeout(HANDSHAKE, negotiate(&mut socket, socks))
            .await
            .map_err(|_| Refused)??;
    }
    let channel: Channel = match route.open() {
        Ok(channel) => channel,
        Err(_) => {
            if socks.is_some() {
                // General SOCKS server failure. No channel was opened.
                let _ = socket.write_all(&reply(0x01)).await;
            }
            return Err(Refused);
        }
    };
    if socks.is_some() && socket.write_all(&reply(0x00)).await.is_err() {
        return Err(Refused);
    }
    let _ = socket.set_nodelay(true);
    counters.opened.fetch_add(1, Ordering::AcqRel);
    counters.open.fetch_add(1, Ordering::AcqRel);
    pipe(socket, channel).await;
    counters.open.fetch_sub(1, Ordering::AcqRel);
    Ok(())
}

/// Carry one connection over one channel. A channel that ends closes the
/// driver socket; bytes are never replayed on a different channel.
///
/// The driver may half-close first and still read the reply, so its EOF
/// waits for the channel. When the channel's output ends first, the relay
/// stops reading from the driver at once: anything the driver writes after
/// that is dropped, never sent, and the driver sees the connection close.
/// An idle driver therefore cannot hold the relay, its permit or the exited
/// OpenSSH child. The database servers routed here close both directions
/// together, and nothing retries the dropped bytes.
async fn pipe(socket: TcpStream, channel: Channel) {
    let Channel { io, mut child } = channel;
    let (mut output, mut input) = io.into_inner();
    let (mut from_driver, mut to_driver) = socket.into_split();
    let upstream = async move {
        let _ = tokio::io::copy(&mut from_driver, &mut input).await;
        // Closing the pipe is the half-close OpenSSH forwards as EOF.
        drop(input);
    };
    let downstream = async move {
        let _ = tokio::io::copy(&mut output, &mut to_driver).await;
        let _ = to_driver.shutdown().await;
    };
    tokio::pin!(upstream, downstream);
    tokio::select! {
        () = &mut upstream => downstream.await,
        () = &mut downstream => {}
    }
    if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
        let _ = child.start_kill();
    }
}

fn reply(code: u8) -> [u8; 10] {
    [0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
}

/// RFC 1928 with RFC 1929 username/password authentication only.
async fn negotiate(socket: &mut TcpStream, socks: &Socks) -> Result<(), Refused> {
    let fail = |_| Refused;
    let mut head = [0u8; 2];
    socket.read_exact(&mut head).await.map_err(fail)?;
    if head[0] != 0x05 || head[1] == 0 {
        return Err(Refused);
    }
    let mut methods = vec![0u8; head[1] as usize];
    socket.read_exact(&mut methods).await.map_err(fail)?;
    if !methods.contains(&0x02) {
        let _ = socket.write_all(&[0x05, 0xff]).await;
        return Err(Refused);
    }
    socket.write_all(&[0x05, 0x02]).await.map_err(fail)?;
    let mut version = [0u8; 2];
    socket.read_exact(&mut version).await.map_err(fail)?;
    if version[0] != 0x01 {
        return Err(Refused);
    }
    let mut user = vec![0u8; version[1] as usize];
    socket.read_exact(&mut user).await.map_err(fail)?;
    let mut length = [0u8; 1];
    socket.read_exact(&mut length).await.map_err(fail)?;
    let mut password = Zeroizing::new(vec![0u8; length[0] as usize]);
    socket.read_exact(&mut password).await.map_err(fail)?;
    let authenticated =
        same(&user, SOCKS_USER.as_bytes()) & same(&password, socks.password.as_bytes());
    if !authenticated {
        let _ = socket.write_all(&[0x01, 0x01]).await;
        return Err(Refused);
    }
    socket.write_all(&[0x01, 0x00]).await.map_err(fail)?;
    let mut request = [0u8; 4];
    socket.read_exact(&mut request).await.map_err(fail)?;
    if request[0] != 0x05 || request[2] != 0x00 {
        return Err(Refused);
    }
    let host = match request[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            socket.read_exact(&mut ip).await.map_err(fail)?;
            Some(IpAddr::from(ip).to_string())
        }
        0x04 => {
            let mut ip = [0u8; 16];
            socket.read_exact(&mut ip).await.map_err(fail)?;
            Some(IpAddr::from(ip).to_string())
        }
        0x03 => {
            let mut length = [0u8; 1];
            socket.read_exact(&mut length).await.map_err(fail)?;
            let mut name = vec![0u8; length[0] as usize];
            socket.read_exact(&mut name).await.map_err(fail)?;
            String::from_utf8(name)
                .ok()
                .filter(|n| n.is_ascii())
                .map(|n| n.to_ascii_lowercase())
        }
        _ => {
            let _ = socket.write_all(&reply(0x08)).await;
            return Err(Refused);
        }
    };
    let mut port = [0u8; 2];
    socket.read_exact(&mut port).await.map_err(fail)?;
    if request[1] != 0x01 {
        let _ = socket.write_all(&reply(0x07)).await;
        return Err(Refused);
    }
    if host.as_deref() != Some(socks.host.as_str()) || u16::from_be_bytes(port) != socks.port {
        // Not allowed by ruleset: only the profile's own endpoint.
        let _ = socket.write_all(&reply(0x02)).await;
        return Err(Refused);
    }
    Ok(())
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tokio::process::Command;

    /// Echo through a local `cat` child in place of `ssh -W`.
    struct Echo {
        owned: AtomicBool,
        spawned: AtomicUsize,
    }
    impl Route for Echo {
        fn open(&self) -> io::Result<Channel> {
            self.spawned.fetch_add(1, Ordering::AcqRel);
            let child = Command::new("cat")
                .kill_on_drop(true)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            Channel::from_child(child)
        }
        fn owns_utility_socket(&self, pid: u32, _: u16, _: u16) -> bool {
            pid == std::process::id() && self.owned.load(Ordering::Acquire)
        }
    }

    fn echo(owned: bool) -> Arc<Echo> {
        Arc::new(Echo {
            owned: AtomicBool::new(owned),
            spawned: AtomicUsize::new(0),
        })
    }

    async fn settle(forward: &Forward, f: impl Fn(ForwardStats) -> bool) -> ForwardStats {
        for _ in 0..200 {
            let stats = forward.stats();
            if f(stats) {
                return stats;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        forward.stats()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plain_forward_relays_owned_sockets_and_closes_with_the_channel() {
        let route = echo(true);
        let forward = Forward::plain(route.clone()).await.unwrap();
        assert!(forward.address().ip().is_loopback());
        let mut socket = TcpStream::connect(forward.address()).await.unwrap();
        socket.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        socket.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        assert_eq!(forward.stats().open, 1);
        socket.shutdown().await.unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).await.unwrap();
        let stats = settle(&forward, |s| s.open == 0).await;
        assert_eq!((stats.open, stats.opened, stats.refused), (0, 1, 0));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn foreign_sockets_are_refused_before_a_channel_opens() {
        let route = echo(false);
        let forward = Forward::plain(route.clone()).await.unwrap();
        let mut socket = TcpStream::connect(forward.address()).await.unwrap();
        let mut rest = Vec::new();
        let _ = socket.read_to_end(&mut rest).await;
        assert!(rest.is_empty());
        let stats = settle(&forward, |s| s.refused == 1).await;
        assert_eq!((stats.opened, stats.refused), (0, 1));
        assert_eq!(route.spawned.load(Ordering::Acquire), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_the_forward_ends_open_channels_and_the_listener() {
        let route = echo(true);
        let forward = Forward::plain(route.clone()).await.unwrap();
        let address = forward.address();
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(b"x").await.unwrap();
        socket.read_exact(&mut [0u8; 1]).await.unwrap();
        drop(forward);
        let mut rest = Vec::new();
        let ended = timeout(Duration::from_secs(5), socket.read_to_end(&mut rest)).await;
        assert!(ended.is_ok(), "the relay outlived its forward");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(address).await.is_err());
    }

    /// A route whose channel ends at once, as when the bastion or the
    /// database closes the connection.
    struct Ended;

    impl Route for Ended {
        fn open(&self) -> io::Result<Channel> {
            let child = Command::new("true")
                .kill_on_drop(true)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            Channel::from_child(child)
        }
        fn owns_utility_socket(&self, pid: u32, _: u16, _: u16) -> bool {
            pid == std::process::id()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_ended_channel_releases_its_relay_while_the_driver_stays_idle() {
        let forward = Forward::plain(Arc::new(Ended)).await.unwrap();
        // Fill every permit with drivers that never write or close.
        let mut idle = Vec::new();
        for _ in 0..MAX_CHANNELS {
            idle.push(TcpStream::connect(forward.address()).await.unwrap());
        }
        let stats = settle(&forward, |s| s.opened == MAX_CHANNELS && s.open == 0).await;
        assert_eq!(
            (stats.opened, stats.open, stats.refused),
            (MAX_CHANNELS, 0, 0)
        );
        for socket in &mut idle {
            let mut rest = Vec::new();
            let ended = timeout(Duration::from_secs(5), socket.read_to_end(&mut rest)).await;
            assert!(ended.is_ok(), "the driver did not see the channel end");
        }
        // The released permits admit new drivers while the old ones stay open.
        for _ in 0..8 {
            idle.push(TcpStream::connect(forward.address()).await.unwrap());
        }
        let stats = settle(&forward, |s| s.opened == MAX_CHANNELS + 8 && s.open == 0).await;
        assert_eq!(
            (stats.opened, stats.open, stats.refused),
            (MAX_CHANNELS + 8, 0, 0)
        );
    }

    /// The first `MAX_CHANNELS` ownership checks are slow refusals, as for
    /// another local process flooding the forward. Later sockets are owned.
    struct Flooded(AtomicUsize);

    impl Route for Flooded {
        fn open(&self) -> io::Result<Channel> {
            Echo {
                owned: AtomicBool::new(true),
                spawned: AtomicUsize::new(0),
            }
            .open()
        }
        fn owns_utility_socket(&self, pid: u32, _: u16, _: u16) -> bool {
            if self.0.fetch_add(1, Ordering::AcqRel) < MAX_CHANNELS {
                std::thread::sleep(Duration::from_millis(800));
                return false;
            }
            pid == std::process::id()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn foreign_sockets_being_checked_hold_no_channel_permit() {
        let route = Arc::new(Flooded(AtomicUsize::new(0)));
        let forward = Forward::plain(route.clone()).await.unwrap();
        let mut foreign = Vec::new();
        for _ in 0..MAX_CHANNELS {
            foreign.push(TcpStream::connect(forward.address()).await.unwrap());
        }
        for _ in 0..200 {
            if route.0.load(Ordering::Acquire) >= MAX_CHANNELS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(route.0.load(Ordering::Acquire), MAX_CHANNELS);
        // Every foreign check is still running. An owned driver still gets a channel.
        let mut socket = TcpStream::connect(forward.address()).await.unwrap();
        socket.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        timeout(Duration::from_millis(500), socket.read_exact(&mut buf))
            .await
            .expect("the owned driver waited behind foreign checks")
            .unwrap();
        assert_eq!(&buf, b"ping");
        let stats = settle(&forward, |s| s.refused == MAX_CHANNELS).await;
        assert_eq!((stats.opened, stats.refused), (1, MAX_CHANNELS));
    }

    async fn greet(socket: &mut TcpStream, user: &str, password: &str) -> u8 {
        socket.write_all(&[0x05, 0x01, 0x02]).await.unwrap();
        let mut choice = [0u8; 2];
        socket.read_exact(&mut choice).await.unwrap();
        assert_eq!(choice, [0x05, 0x02]);
        let mut auth = vec![0x01, user.len() as u8];
        auth.extend_from_slice(user.as_bytes());
        auth.push(password.len() as u8);
        auth.extend_from_slice(password.as_bytes());
        socket.write_all(&auth).await.unwrap();
        let mut status = [0u8; 2];
        socket.read_exact(&mut status).await.unwrap();
        status[1]
    }

    async fn connect(socket: &mut TcpStream, host: &str, port: u16) -> u8 {
        let mut request = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&port.to_be_bytes());
        socket.write_all(&request).await.unwrap();
        let mut answer = [0u8; 10];
        socket.read_exact(&mut answer).await.unwrap();
        answer[1]
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn socks_admits_only_its_credential_and_exact_endpoint() {
        let route = echo(true);
        let forward = Forward::socks5(route.clone(), "Mongo.Example.Test", 27017)
            .await
            .unwrap();
        let (user, password) = forward.socks5_credentials().unwrap();

        let mut wrong = TcpStream::connect(forward.address()).await.unwrap();
        assert_eq!(greet(&mut wrong, &user, "not-the-password").await, 0x01);

        for (host, port) in [
            ("other.example.test", 27017),
            ("mongo.example.test", 27018),
            ("127.0.0.1", 27017),
        ] {
            let mut socket = TcpStream::connect(forward.address()).await.unwrap();
            assert_eq!(greet(&mut socket, &user, &password).await, 0x00);
            assert_eq!(connect(&mut socket, host, port).await, 0x02);
        }
        assert_eq!(route.spawned.load(Ordering::Acquire), 0);

        let mut socket = TcpStream::connect(forward.address()).await.unwrap();
        assert_eq!(greet(&mut socket, &user, &password).await, 0x00);
        assert_eq!(
            connect(&mut socket, "mongo.example.test", 27017).await,
            0x00
        );
        socket.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        socket.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");
        let stats = settle(&forward, |s| s.refused == 4).await;
        assert_eq!((stats.open, stats.opened, stats.refused), (1, 1, 4));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn socks_without_password_authentication_is_refused() {
        let forward = Forward::socks5(echo(true), "db.example.test", 1)
            .await
            .unwrap();
        let mut socket = TcpStream::connect(forward.address()).await.unwrap();
        socket.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut choice = [0u8; 2];
        socket.read_exact(&mut choice).await.unwrap();
        assert_eq!(choice, [0x05, 0xff]);
    }
}
