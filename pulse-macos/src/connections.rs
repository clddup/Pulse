//! On-demand, read-only socket metadata. Never resolve hosts or inspect traffic.
use pulse_core::ProcessKey;
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_FDS: usize = 16384;
const MAX_ROWS: usize = 8192;

#[repr(C)]
#[derive(Default)]
struct Raw {
    generation: u64,
    local: [u8; 16],
    peer: [u8; 16],
    port: u16,
    peer_port: u16,
    ipv6: u8,
    tcp: u8,
    state: u8,
}

unsafe extern "C" {
    fn pulse_socket(pid: i32, fd: i32, out: *mut Raw) -> i32;
}

pub use pulse_core::connections::{Report, Socket};

/// MCP requires current ownership as well as a matching start time.
pub fn read_owned(keys: &[ProcessKey], active: &dyn Fn() -> bool) -> Report {
    Reader::default().collect(keys.iter().copied(), active, super::diagnostics::owned)
}

#[derive(Default)]
pub struct Reader {
    fds: Vec<libc::proc_fdinfo>,
}

impl Reader {
    fn list(&mut self, pid: i32) -> Option<(&[libc::proc_fdinfo], bool)> {
        let size = size_of::<libc::proc_fdinfo>();
        let mut capacity = self.fds.len().max(128);
        loop {
            self.fds.resize(
                capacity,
                libc::proc_fdinfo {
                    proc_fd: 0,
                    proc_fdtype: 0,
                },
            );
            let bytes = capacity * size;
            // proc_pidinfo copies at most the supplied number of bytes.
            let read = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDLISTFDS,
                    0,
                    self.fds.as_mut_ptr().cast(),
                    bytes as i32,
                )
            };
            if read <= 0 || read as usize > bytes || !(read as usize).is_multiple_of(size) {
                return None;
            }
            let count = read as usize / size;
            if count < capacity || capacity == MAX_FDS {
                return Some((&self.fds[..count], count == capacity));
            }
            capacity *= 2;
        }
    }

    pub fn read(
        &mut self,
        keys: impl IntoIterator<Item = ProcessKey>,
        cancel: &AtomicBool,
    ) -> Report {
        self.collect(keys, &|| !cancel.load(Ordering::Relaxed), |key| {
            super::check(key).is_ok()
        })
    }

    fn collect(
        &mut self,
        keys: impl IntoIterator<Item = ProcessKey>,
        active: &dyn Fn() -> bool,
        verify: fn(ProcessKey) -> bool,
    ) -> Report {
        let mut report = Report::default();
        for key in keys {
            if !active() {
                break;
            }
            if report.rows.len() == MAX_ROWS {
                report.limited = true;
                break;
            }
            let Some((fds, full)) = verify(key).then(|| self.list(key.pid)).flatten() else {
                report.unreadable += 1;
                continue;
            };
            report.limited |= full;
            let start = report.rows.len();
            for entry in fds {
                if entry.proc_fdtype != libc::PROX_FDTYPE_SOCKET as u32 {
                    continue;
                }
                if !active() {
                    return Report::default();
                }
                if report.rows.len() == MAX_ROWS {
                    report.limited = true;
                    break;
                }
                let fd = entry.proc_fd;
                let mut raw = Raw::default();
                // Raw and PulseSocket have matching C layout; no pointer escapes.
                match unsafe { pulse_socket(key.pid, fd, &mut raw) } {
                    0 => continue,
                    1 => {}
                    _ => {
                        report.skipped_fds += 1;
                        continue;
                    }
                }
                let ip = |a: [u8; 16]| {
                    if raw.ipv6 != 0 {
                        IpAddr::from(a)
                    } else {
                        IpAddr::V4(Ipv4Addr::new(a[0], a[1], a[2], a[3]))
                    }
                };
                report.rows.push(Socket {
                    key,
                    generation: raw.generation,
                    fd,
                    local: ip(raw.local),
                    port: raw.port,
                    peer: (raw.peer_port != 0).then(|| (ip(raw.peer), raw.peer_port)),
                    tcp: (raw.tcp != 0).then_some(raw.state),
                });
            }
            // Never associate a replacement process's sockets with the old owner.
            if report.rows.len() > start && !verify(key) {
                report.rows.truncate(start);
                report.unreadable += 1;
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};
    #[test]
    fn loopback_connections_and_stale_owner() {
        let pid = std::process::id() as i32;
        let key = ProcessKey {
            session: super::super::session_id(),
            pid,
            start: pulse_core::Start::Mach(super::super::usage(pid).unwrap().ri_proc_start_abstime),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = listener.local_addr().unwrap();
        let client = TcpStream::connect(local).unwrap();
        let (_server, peer) = listener.accept().unwrap();
        let udp = UdpSocket::bind("[::1]:0").unwrap();
        let udp_addr = udp.local_addr().unwrap();
        let mut reader = Reader::default();
        let cancel = AtomicBool::new(false);
        let rows = reader.read([key], &cancel).rows;
        assert!(rows.iter().any(|r| r.local == local.ip()
            && r.port == local.port()
            && r.peer.is_none()
            && r.tcp == Some(1)));
        assert!(rows.iter().any(|r| r.port == local.port()
            && r.peer == Some((peer.ip(), peer.port()))
            && r.tcp == Some(4)));
        assert!(
            rows.iter()
                .any(|r| r.local == udp_addr.ip() && r.port == udp_addr.port() && r.tcp.is_none())
        );
        drop(client);
        let stale = ProcessKey {
            start: pulse_core::Start::Mach(0),
            ..key
        };
        assert!(reader.read([stale], &cancel).rows.is_empty());
        assert!(reader.read([key], &AtomicBool::new(true)).rows.is_empty());
    }
}

#[test]
#[ignore = "read local socket metadata; print aggregate counts only"]
fn live_connections() {
    use pulse_core::Source;
    let mut mac = super::Mac::default();
    let _listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = _listener.local_addr().unwrap().port();
    for n in 1..=3 {
        let ps = mac.read(n).rows.unwrap();
        let now = std::time::Instant::now();
        let report = Reader::default().read(ps.iter().map(|p| p.key), &AtomicBool::new(false));
        eprintln!(
            "scan {:?}: processes={}, unavailable={}, sockets={}, skipped={}, limited={}",
            now.elapsed(),
            ps.len(),
            report.unreadable,
            report.rows.len(),
            report.skipped_fds,
            report.limited
        );
        assert!(
            report
                .rows
                .iter()
                .any(|r| r.key.pid == std::process::id() as i32
                    && r.port == port
                    && r.tcp == Some(1))
        );
    }
}
