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
