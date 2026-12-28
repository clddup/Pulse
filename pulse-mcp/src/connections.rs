//! A single live observation, not a history or a copy of the GUI's connection table.
use crate::{
    context::{Context, now_ms},
    query::{lookup, reference},
};
use pulse_core::{Snapshot, connections::Socket};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Instant};

// Indexed by Darwin's TSI_S_* values. UDP has no TCP state.
pub const TCP_STATES: [&str; 11] = [
    "closed",
    "listen",
    "syn_sent",
    "syn_received",
    "established",
    "close_wait",
    "fin_wait_1",
    "closing",
    "last_ack",
    "fin_wait_2",
    "time_wait",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    name: Option<String>,
    process_ref: Option<String>,
    local_port: Option<u16>,
    remote_port: Option<u16>,
    protocol: Option<String>,
    family: Option<String>,
    state: Option<String>,
    limit: Option<usize>,
    #[serde(default = "addresses_by_default")]
    include_addresses: bool,
}

fn addresses_by_default() -> bool {
    true
}

impl Filter {
    fn valid(&self) -> bool {
        self.name
            .as_ref()
            .is_none_or(|v| !v.trim().is_empty() && v.chars().count() <= 128)
            && self
                .process_ref
                .as_ref()
                .is_none_or(|v| (1..=96).contains(&v.len()))
            && self.local_port != Some(0)
            && self.remote_port != Some(0)
            && matches!(self.protocol.as_deref(), None | Some("tcp" | "udp"))
            && matches!(self.family.as_deref(), None | Some("ipv4" | "ipv6"))
            && self
                .state
                .as_deref()
                .is_none_or(|v| TCP_STATES.contains(&v) && self.protocol.as_deref() != Some("udp"))
            && (1..=50).contains(&self.limit.unwrap_or(20))
    }

    fn matches(&self, row: &Socket, protocol: &str, family: &str, state: Option<&str>) -> bool {
        self.local_port.is_none_or(|v| v == row.port)
            && self
                .remote_port
                .is_none_or(|v| Some(v) == row.peer.map(|(_, port)| port))
            && self.protocol.as_deref().is_none_or(|v| v == protocol)
            && self.family.as_deref().is_none_or(|v| v == family)
            && self.state.as_deref().is_none_or(|v| Some(v) == state)
    }
}

pub(crate) fn list(
    s: &Snapshot,
    uid: u32,
    args: Value,
    ctx: &Context,
    deadline: Instant,
) -> Result<Value, Value> {
    let bad = || json!({"error":"invalid_arguments"});
    let f: Filter = serde_json::from_value(args).map_err(|_| bad())?;
    if !f.valid() {
        return Err(bad());
    }
    let src = ctx.sources.ok_or_else(|| json!({"status":"unsupported"}))?;
    let active = || ctx.active() && Instant::now() < deadline;
    let check = || {
        if active() {
            Ok(())
        } else {
            Err(json!({"status":"busy"}))
        }
    };
    check()?;
    let changed = || json!({"error":"process_changed_or_unavailable"});
    let target = if let Some(t) = &f.process_ref {
        let key = lookup(s, uid, t).ok_or_else(changed)?.key;
        if !(src.owned)(key) {
            return Err(changed());
        }
        Some(key)
    } else {
        None
    };
    let name = f.name.as_deref().map(|n| n.trim().to_lowercase());
    let mut owners = HashMap::new();
    let mut keys = Vec::new();
    let mut unverified = 0;
    for p in &s.rows {
        if p.uid != Ok(uid) || target.is_some_and(|key| key != p.key) {
            continue;
        }
        if !p.key.reliable() {
            unverified += 1;
            continue;
        }
        if let Some(n) = &name
            && !p.name.as_ref().is_ok_and(|v| v.to_lowercase().contains(n))
        {
            continue;
        }
        keys.push(p.key);
        owners.insert(p.key, p);
    }
    check()?;
    let report = (src.connections)(&keys, &active);
    check()?;
    if let Some(key) = target
        && !(src.owned)(key)
    {
        return Err(changed());
    }
    let mut rows = Vec::new();
    let (mut matched, mut listen, mut established, mut udp) = (0, 0, 0, 0);
    let mut verified = HashMap::new();
    for row in report.rows {
        let Some(p) = owners.get(&row.key) else {
            continue;
        };
        let protocol = if row.tcp.is_some() { "tcp" } else { "udp" };
        let family = if row.local.is_ipv4() { "ipv4" } else { "ipv6" };
        let state = row
            .tcp
            .map(|i| TCP_STATES.get(i as usize).copied().unwrap_or("unknown"));
        if !f.matches(&row, protocol, family, state) {
            continue;
        }
        // Recheck once per matching owner after collection, before counting or disclosing rows.
        if !*verified.entry(row.key).or_insert_with(|| {
            let valid = target.is_some() || (src.owned)(row.key);
            if !valid {
                unverified += 1;
            }
            valid
        }) {
            continue;
        }
        matched += 1;
        match state {
            Some("listen") => listen += 1,
            Some("established") => established += 1,
            None => udp += 1,
            _ => {}
        }
        if rows.len() >= f.limit.unwrap_or(20) {
            continue;
        }
        let scope = if row.local.is_loopback() {
            "loopback"
        } else if row.local.is_unspecified() {
            "wildcard"
        } else {
            "specific"
        };
        let mut item = json!({"pid":row.key.pid,"process_ref":reference(p).ok(),"name":p.name.as_ref().ok(),
            "family":family,"protocol":protocol,"state":state,"local_scope":scope,
            "local_port":row.port,"remote_port":row.peer.map(|(_,port)|port)});
        if f.include_addresses {
            item["local_address"] = json!(row.local);
            item["remote_address"] = json!(row.peer.map(|(ip, _)| ip));
        }
        rows.push(item);
    }
    check()?;
    Ok(
        json!({"observed_at_ms":now_ms(),"connections":rows,"matched":matched,"truncated":matched>rows.len(),
        "counts":{"listen":listen,"established":established,"udp":udp},
        "coverage":{"scope":"current_user","candidates":keys.len(),"unverified":unverified,
            "unreadable":report.unreadable,"skipped_fds":report.skipped_fds,"limited":report.limited,
            "addresses_included":f.include_addresses}}),
    )
}
