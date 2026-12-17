// Find the owner of the client end of a loopback TCP connection on macOS.
//
// The desktop runs without privilege, so proc_pidfdinfo can inspect only the
// processes of its own user. Finding the client socket among them proves the
// owner. Not finding it, including when another user holds it, means reject.
#include <arpa/inet.h>
#include <errno.h>
#include <libproc.h>
#include <netinet/in.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/proc_info.h>
#include <sys/socket.h>

// Both the effective and the real user must match, so a set-user-ID program started
// by another user does not count as ours.
static int runs_as(pid_t pid, uint32_t uid) {
    struct proc_bsdshortinfo info;
    if (proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, &info, sizeof info) != (int)sizeof info) {
        return 0;
    }
    return info.pbsi_uid == uid && info.pbsi_ruid == uid;
}

static int holds(pid_t pid, uint16_t peer_port, uint16_t server_port) {
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (bytes <= 0) {
        return 0;
    }
    // Leave room for descriptors opened between the two calls.
    int capacity = bytes + 32 * (int)sizeof(struct proc_fdinfo);
    struct proc_fdinfo *fds = malloc((size_t)capacity);
    if (fds == NULL) {
        return -1;
    }
    bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, capacity);
    int found = 0;
    for (int i = 0; bytes > 0 && i < bytes / (int)sizeof(struct proc_fdinfo); i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) {
            continue;
        }
        struct socket_fdinfo socket;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &socket, sizeof socket) !=
            (int)sizeof socket) {
            continue;
        }
        if (socket.psi.soi_family != AF_INET || socket.psi.soi_kind != SOCKINFO_TCP) {
            continue;
        }
        // A closed socket keeps its old addresses while a process still holds the fd, but
        // its port is free for anyone to bind. Only a live connection proves ownership.
        if (socket.psi.soi_proto.pri_tcp.tcpsi_state != TSI_S_ESTABLISHED) {
            continue;
        }
        const struct in_sockinfo *in = &socket.psi.soi_proto.pri_tcp.tcpsi_ini;
        uint32_t loopback = htonl(INADDR_LOOPBACK);
        if (ntohs((uint16_t)in->insi_lport) == peer_port &&
            ntohs((uint16_t)in->insi_fport) == server_port &&
            in->insi_laddr.ina_46.i46a_addr4.s_addr == loopback &&
            in->insi_faddr.ina_46.i46a_addr4.s_addr == loopback) {
            found = 1;
            break;
        }
    }
    free(fds);
    return found;
}

// 1: a process running with effective user `uid` holds 127.0.0.1:peer_port
// connected to 127.0.0.1:server_port. 0: no such process. -1: lookup failed.
int ds_assistant_peer_owned(uint32_t uid, uint16_t peer_port, uint16_t server_port) {
    int bytes = proc_listpids(PROC_UID_ONLY, uid, NULL, 0);
    if (bytes <= 0) {
        return -1;
    }
    int capacity = bytes + 64 * (int)sizeof(pid_t);
    pid_t *pids = malloc((size_t)capacity);
    if (pids == NULL) {
        return -1;
    }
    bytes = proc_listpids(PROC_UID_ONLY, uid, pids, capacity);
    int result = bytes > 0 ? 0 : -1;
    for (int i = 0; bytes > 0 && i < bytes / (int)sizeof(pid_t); i++) {
        if (pids[i] <= 0 || !runs_as(pids[i], uid)) {
            continue;
        }
        int held = holds(pids[i], peer_port, server_port);
        if (held != 0) {
            result = held;
            break;
        }
    }
    free(pids);
    return result;
}
