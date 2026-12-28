// Use the SDK's socket_fdinfo layout rather than mirroring its unions in Rust.
#include <libproc.h>
#include <sys/proc_info.h>
#include <arpa/inet.h>
#include <string.h>

struct PulseSocket {
    uint64_t generation;
    uint8_t local[16], peer[16];
    uint16_t port, peer_port;
    uint8_t ipv6, tcp, state;
};

// -1: unreadable or raced close, 0: not a bound Internet socket, 1: result
int pulse_socket(int pid, int fd, struct PulseSocket *out) {
    struct socket_fdinfo info;
    if (proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, &info, sizeof(info)) != sizeof(info))
        return -1;
    const struct socket_info *so = &info.psi;
    if (so->soi_family != AF_INET && so->soi_family != AF_INET6) return 0;
    const struct in_sockinfo *in;
    if (so->soi_kind == SOCKINFO_TCP) {
        in = &so->soi_proto.pri_tcp.tcpsi_ini;
        out->tcp = 1;
        out->state = so->soi_proto.pri_tcp.tcpsi_state;
    } else if (so->soi_kind == SOCKINFO_IN && so->soi_protocol == IPPROTO_UDP) {
        in = &so->soi_proto.pri_in;
    } else return 0;
    out->generation = in->insi_gencnt;
    out->port = ntohs((uint16_t)in->insi_lport);
    if (!out->port) return 0;
    out->peer_port = ntohs((uint16_t)in->insi_fport);
    out->ipv6 = so->soi_family == AF_INET6 && in->insi_vflag != INI_IPV4;
    if (out->ipv6) {
        memcpy(out->local, &in->insi_laddr.ina_6, 16);
        memcpy(out->peer, &in->insi_faddr.ina_6, 16);
    } else {
        memcpy(out->local, &in->insi_laddr.ina_46.i46a_addr4, 4);
        memcpy(out->peer, &in->insi_faddr.ina_46.i46a_addr4, 4);
    }
    return 1;
}
