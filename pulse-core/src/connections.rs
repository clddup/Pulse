//! Local socket observations shared by the connection view and diagnostics.
use crate::ProcessKey;
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Socket {
    pub key: ProcessKey,
    pub generation: u64,
    pub fd: i32,
    pub local: IpAddr,
    pub port: u16,
    pub peer: Option<(IpAddr, u16)>,
    /// Darwin TSI_S_*; UDP has no TCP state.
    pub tcp: Option<u8>,
}

#[derive(Default)]
pub struct Report {
    pub rows: Vec<Socket>,
    pub unreadable: usize,
    pub skipped_fds: usize,
    pub limited: bool,
}

use std::collections::HashSet;
#[derive(Default)]
pub struct Totals {
    // None means all members agree, including all peers absent.
    pub distinct: [Option<usize>; 5],
    pub listen: usize,
    pub connected: usize,
    pub udp: usize,
    pub mixed_state: bool,
    pub mixed_family: bool,
}

impl Totals {
    /// A missing cardinality means all values agree, including absent peers.
    pub fn summarize<'a>(rows: impl Iterator<Item = &'a Socket> + Clone) -> Self {
        let mut totals = Self::default();
        let Some(first) = rows.clone().next() else {
            return totals;
        };
        macro_rules! distinct {
            ($field:expr) => {{
                let value = ($field)(first);
                rows.clone().any(|r| ($field)(r) != value).then(|| {
                    rows.clone()
                        .filter_map($field)
                        .collect::<HashSet<_>>()
                        .len()
                })
            }};
        }
        totals.distinct = [
            distinct!(|s: &Socket| Some(s.key.pid)),
            distinct!(|s: &Socket| Some(s.local)),
            distinct!(|s: &Socket| Some(s.port)),
            distinct!(|s: &Socket| s.peer.map(|p| p.0)),
            distinct!(|s: &Socket| s.peer.map(|p| p.1)),
        ];
        for r in rows {
            let t = &mut totals;
            t.mixed_state |= r.tcp != first.tcp;
            t.mixed_family |= r.local.is_ipv4() != first.local.is_ipv4();
            match r.tcp {
                Some(1) => t.listen += 1,
                Some(4) => t.connected += 1,
                None => t.udp += 1,
                _ => {}
            }
        }
        totals
    }
}
