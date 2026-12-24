//! Authenticate libpq's connecting socket while the pg_dump process and
//! accepted stream are both held. Every platform checks the complete TCP tuple.
#[cfg(target_os = "macos")]
pub(super) fn owns(pid: u32, client: u16, server: u16) -> bool {
    unsafe extern "C" {
        fn ds_dump_owns_socket(pid: i32, client: u16, server: u16) -> bool;
    }
    pid != 0
        && i32::try_from(pid).is_ok_and(|pid| {
            // The shim uses libproc with bounded storage and borrows no Rust data.
            unsafe { ds_dump_owns_socket(pid, client, server) }
        })
}

#[cfg(target_os = "linux")]
pub(super) fn owns(pid: u32, client: u16, server: u16) -> bool {
    use std::{
        fs,
        io::{BufRead, BufReader},
    };
    if pid == 0 {
        return false;
    }
    let root = std::path::PathBuf::from(format!("/proc/{pid}"));
    let Ok(table) = fs::File::open(root.join("net/tcp")) else {
        return false;
    };
    let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
    let local = format!("{loopback:08X}:{client:04X}");
    let remote = format!("{loopback:08X}:{server:04X}");
    // The proc TCP table describes the child's network namespace. Its inode
    // must also be a live socket descriptor in that exact child.
    let Some(inode) = BufReader::new(table)
        .lines()
        .map_while(Result::ok)
        .find_map(|line| {
            let mut fields = line.split_ascii_whitespace().skip(1);
            if fields.next()? != local || fields.next()? != remote || fields.next()? != "01" {
                return None;
            }
            let inode = fields.nth(5)?.parse::<u64>().ok()?;
            (inode != 0).then_some(inode)
        })
    else {
        return false;
    };
    let target = std::path::PathBuf::from(format!("socket:[{inode}]"));
    fs::read_dir(root.join("fd")).is_ok_and(|fds| {
        fds.flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|link| link == target))
    })
}

#[cfg(windows)]
pub(super) fn owns(pid: u32, client: u16, server: u16) -> bool {
    use std::{mem::size_of, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
    };
    const AF_INET: u32 = 2;
    const MAX_TABLE: usize = 16 * 1024 * 1024;
    if pid == 0 {
        return false;
    }
    let mut bytes = 0;
    let read = |table, bytes: &mut u32| unsafe {
        GetExtendedTcpTable(table, bytes, 0, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
    };
    // The process handle remains live for this entire lookup. Use u32 storage
    // for the alignment of MIB_TCPTABLE_OWNER_PID, including its row array.
    let mut status = read(ptr::null_mut(), &mut bytes);
    for _ in 0..3 {
        if status != ERROR_INSUFFICIENT_BUFFER || !(4..=MAX_TABLE).contains(&(bytes as usize)) {
            return false;
        }
        let mut table = vec![0u32; (bytes as usize).div_ceil(4)];
        status = read(table.as_mut_ptr().cast(), &mut bytes);
        if status != NO_ERROR {
            continue;
        }
        let count = table[0] as usize;
        if count > (table.len() - 1) * 4 / size_of::<MIB_TCPROW_OWNER_PID>() {
            return false;
        }
        let rows = unsafe {
            std::slice::from_raw_parts(table.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), count)
        };
        let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
        return rows.iter().any(|row| {
            row.dwOwningPid == pid
                && row.dwState == 5
                && row.dwLocalAddr == loopback
                && row.dwRemoteAddr == loopback
                && u16::from_be(row.dwLocalPort as u16) == client
                && u16::from_be(row.dwRemotePort as u16) == server
        });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::owns;
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpListener, TcpStream},
        process::{Command, Stdio},
        time::Duration,
    };

    #[test]
    #[ignore = "child process for the utility socket ownership test"]
    fn utility_client() {
        let port = std::env::var("DS_TEST_UTILITY_PEER_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        socket.write_all(&[1]).unwrap();
        socket.read_exact(&mut [0]).unwrap();
    }

    #[test]
    fn pg_dump_socket_must_belong_to_the_live_child() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tunnel::utility_peer::tests::utility_client",
            ])
            .env("DS_TEST_UTILITY_PEER_PORT", address.port().to_string())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let (mut socket, peer) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    assert!(child.try_wait().unwrap().is_none());
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("test utility did not connect: {e}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        socket.read_exact(&mut [0]).unwrap();
        listener.set_nonblocking(false).unwrap();
        let mut other = TcpStream::connect(address).unwrap();
        other.write_all(&[1]).unwrap();
        let (_accepted, other_peer) = listener.accept().unwrap();
        assert!(owns(child.id(), peer.port(), address.port()));
        assert!(!owns(std::process::id(), peer.port(), address.port()));
        assert!(!owns(child.id(), other_peer.port(), address.port()));
        assert!(owns(std::process::id(), other_peer.port(), address.port()));
        drop(other);
        socket.write_all(&[1]).unwrap();
        assert!(child.wait().unwrap().success());
    }
}
