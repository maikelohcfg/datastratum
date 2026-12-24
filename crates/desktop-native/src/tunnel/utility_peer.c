#include <arpa/inet.h>
#include <libproc.h>
#include <stdbool.h>
#include <sys/proc_info.h>

// libproc returns a snapshot of this child's fds, then the kernel's TCP
// endpoints for each socket. No process list or privileged inspection is used.
bool ds_dump_owns_socket(int pid, uint16_t client, uint16_t server) {
    struct proc_fdinfo fds[1024];
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, sizeof(fds));
    if (bytes <= 0 || bytes >= (int)sizeof(fds)) return false;
    for (int i = 0; i < bytes / (int)sizeof(fds[0]); i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo info;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO,
                           &info, sizeof(info)) != sizeof(info)) continue;
        if (info.psi.soi_family != AF_INET || info.psi.soi_kind != SOCKINFO_TCP) continue;
        const struct tcp_sockinfo *tcp = &info.psi.soi_proto.pri_tcp;
        const struct in_sockinfo *ip = &tcp->tcpsi_ini;
        if (tcp->tcpsi_state == TSI_S_ESTABLISHED &&
            ip->insi_laddr.ina_46.i46a_addr4.s_addr == htonl(INADDR_LOOPBACK) &&
            ip->insi_faddr.ina_46.i46a_addr4.s_addr == htonl(INADDR_LOOPBACK) &&
            ntohs(ip->insi_lport) == client && ntohs(ip->insi_fport) == server) return true;
    }
    return false;
}
