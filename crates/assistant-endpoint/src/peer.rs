//! Verify that the client end of a loopback connection belongs to the current OS user.
use std::{io, net::SocketAddr, sync::Arc};

/// Answers whether the process holding `peer` (connected to `local`) runs as this OS user.
/// An error or `false` rejects the connection.
pub trait PeerCheck: Send + Sync + 'static {
    fn owned_by_current_user(&self, peer: SocketAddr, local: SocketAddr) -> io::Result<bool>;
}

/// The platform has no verified native check, so the endpoint must stay off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable(pub &'static str);

pub(crate) fn native() -> Result<Arc<dyn PeerCheck>, Unavailable> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        Ok(Arc::new(Native))
    }
    #[cfg(windows)]
    {
        Err(Unavailable(
            "Assistant sign-in is not available on Windows yet. Use pairing with a code instead.",
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        Err(Unavailable(
            "Assistant sign-in is not available on this platform. Use pairing with a code instead.",
        ))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct Native;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn loopback_ports(peer: SocketAddr, local: SocketAddr) -> Option<(u16, u16)> {
    match (peer, local) {
        (SocketAddr::V4(p), SocketAddr::V4(l)) if p.ip().is_loopback() && l.ip().is_loopback() => {
            (*p.ip() == std::net::Ipv4Addr::LOCALHOST && *l.ip() == std::net::Ipv4Addr::LOCALHOST)
                .then_some((p.port(), l.port()))
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn ds_assistant_peer_owned(uid: u32, peer_port: u16, server_port: u16) -> i32;
}

#[cfg(target_os = "macos")]
impl PeerCheck for Native {
    fn owned_by_current_user(&self, peer: SocketAddr, local: SocketAddr) -> io::Result<bool> {
        let Some((peer_port, server_port)) = loopback_ports(peer, local) else {
            return Ok(false);
        };
        let uid = unsafe { libc::geteuid() };
        match unsafe { ds_assistant_peer_owned(uid, peer_port, server_port) } {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err(io::Error::other("peer_lookup_failed")),
        }
    }
}

#[cfg(target_os = "linux")]
impl PeerCheck for Native {
    fn owned_by_current_user(&self, peer: SocketAddr, local: SocketAddr) -> io::Result<bool> {
        let Some((peer_port, server_port)) = loopback_ports(peer, local) else {
            return Ok(false);
        };
        let uid = unsafe { libc::geteuid() };
        // The client end appears with its own address as the local column. IPv4-mapped
        // IPv6 clients appear in tcp6.
        for (file, local_hex, remote_hex) in [
            (
                "/proc/net/tcp",
                format!("0100007F:{peer_port:04X}"),
                format!("0100007F:{server_port:04X}"),
            ),
            (
                "/proc/net/tcp6",
                format!("0000000000000000FFFF00000100007F:{peer_port:04X}"),
                format!("0000000000000000FFFF00000100007F:{server_port:04X}"),
            ),
        ] {
            let table = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if let Some(owner) = linux_owner(&table, &local_hex, &remote_hex) {
                return Ok(owner == uid);
            }
        }
        Ok(false)
    }
}

/// Returns the UID column of the established socket with these hex endpoints.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_owner(table: &str, local: &str, remote: &str) -> Option<u32> {
    table.lines().skip(1).find_map(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // sl local remote st tx:rx tr:when retrnsmt uid ...
        (cols.len() > 7
            && cols[1].eq_ignore_ascii_case(local)
            && cols[2].eq_ignore_ascii_case(remote)
            && cols[3] == "01")
            .then(|| cols[7].parse().ok())
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::linux_owner;
    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1001        0 1 1\n   1: 0100007F:C351 0100007F:1F90 06 00000000:00000000 00:00000000 00000000  1000        0 2 1\n";
    #[test]
    fn reads_owner_of_established_client_socket() {
        assert_eq!(
            linux_owner(TABLE, "0100007F:C350", "0100007F:1F90"),
            Some(1001)
        );
        // TIME_WAIT is not a live client.
        assert_eq!(linux_owner(TABLE, "0100007F:C351", "0100007F:1F90"), None);
        // The server end has the reversed orientation and never matches.
        assert_eq!(linux_owner(TABLE, "0100007F:1F90", "0100007F:C350"), None);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn native_lookup_finds_only_the_client_end() {
        use super::{Native, PeerCheck};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(server).unwrap();
        let (_accepted, peer) = listener.accept().unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
        assert!(Native.owned_by_current_user(peer, server).unwrap());
        // No socket holds this pair.
        let unused =
            std::net::SocketAddr::from(([127, 0, 0, 1], peer.port().wrapping_add(1).max(1)));
        assert!(!Native.owned_by_current_user(unused, server).unwrap());
        // Only 127.0.0.1 on both ends is accepted.
        let other = std::net::SocketAddr::from(([127, 0, 0, 2], peer.port()));
        assert!(!Native.owned_by_current_user(other, server).unwrap());
        // Once the client closes, nothing holds that end any more.
        drop(client);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!Native.owned_by_current_user(peer, server).unwrap());
    }

    /// A client socket that a process still holds after its connection was reset keeps
    /// the old addresses, but its port is free to bind. It must not count as ours.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn native_lookup_rejects_a_reset_connection_still_held() {
        use super::{Native, PeerCheck};
        use std::os::fd::AsRawFd;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(server).unwrap();
        let (accepted, peer) = listener.accept().unwrap();
        assert!(Native.owned_by_current_user(peer, server).unwrap());
        // Close the server end with an immediate reset.
        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        let set = unsafe {
            libc::setsockopt(
                accepted.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&linger as *const libc::linger).cast(),
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            )
        };
        assert_eq!(set, 0);
        drop(accepted);
        std::thread::sleep(std::time::Duration::from_millis(50));
        // The client fd is still open here.
        assert!(!Native.owned_by_current_user(peer, server).unwrap());
        // Its port can now be bound by anyone; a socket bound there is not connected.
        let rebound = std::net::TcpListener::bind(peer);
        assert!(!Native.owned_by_current_user(peer, server).unwrap());
        drop((client, rebound));
    }

    /// A client configured for the endpoint port that tried to connect while the endpoint
    /// was closed keeps a dead socket naming that port. Once the endpoint listens, the
    /// dead socket must not vouch for a connection from its local port.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn native_lookup_rejects_a_refused_connect_still_held() {
        use super::{Native, PeerCheck};
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = closed.local_addr().unwrap();
        drop(closed);
        let loopback = libc::sockaddr_in {
            #[cfg(target_os = "macos")]
            sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from(std::net::Ipv4Addr::LOCALHOST).to_be(),
            },
            sin_zero: [0; 8],
        };
        let size = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
        assert!(fd >= 0);
        // Bind first so the local port is known, then connect to the closed port.
        let bound = unsafe { libc::bind(fd, (&loopback as *const libc::sockaddr_in).cast(), size) };
        assert_eq!(bound, 0);
        let mut local = loopback;
        let mut len = size;
        let named = unsafe {
            libc::getsockname(fd, (&mut local as *mut libc::sockaddr_in).cast(), &mut len)
        };
        assert_eq!(named, 0);
        let peer = std::net::SocketAddr::from(([127, 0, 0, 1], u16::from_be(local.sin_port)));
        let mut target = loopback;
        target.sin_port = server.port().to_be();
        let connected =
            unsafe { libc::connect(fd, (&target as *const libc::sockaddr_in).cast(), size) };
        assert_eq!(connected, -1, "the port was expected to be closed");
        // The endpoint starts on its port; the dead socket is still held.
        let Ok(listener) = std::net::TcpListener::bind(server) else {
            unsafe { libc::close(fd) };
            return; // Another program took the port meanwhile; nothing to check.
        };
        assert!(!Native.owned_by_current_user(peer, server).unwrap());
        unsafe { libc::close(fd) };
        drop(listener);
    }
}
