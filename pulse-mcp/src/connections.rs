//! A single live observation, not a history or a copy of the GUI's connection table.
use crate::{
    context::{Context, now_ms},
    query::{lookup, reference},
};
use pulse_core::{Snapshot, connections::Socket};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    time::Instant,
};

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
    address: Option<String>,
    group_by: Option<String>,
    app_ref: Option<String>,
    #[serde(default)]
    offset: usize,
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
            && self.address.as_ref().is_none_or(|v| {
                !v.is_empty()
                    && v.len() <= 45
                    && v.bytes()
                        .all(|b| b.is_ascii_hexdigit() || matches!(b, b'.' | b':'))
            })
            && self
                .app_ref
                .as_ref()
                .is_none_or(|v| (1..=96).contains(&v.len()))
            && matches!(
                self.group_by.as_deref(),
                None | Some("connection" | "process" | "app")
            )
            && self.offset <= 8192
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
            && self.address.as_deref().is_none_or(|v| {
                row.local.to_string().contains(v)
                    || row.peer.is_some_and(|(ip, _)| ip.to_string().contains(v))
            })
    }
}

struct Group {
    owner: Value,
    sockets: Vec<Socket>,
}

impl Group {
    fn summary(self, addresses: bool) -> Value {
        let mut result = self.owner;
        let rows = self.sockets;
        let n = rows.len();
        let totals = pulse_core::connections::Totals::summarize(rows.iter());
        let [pids, local, ports, remote, peers] = totals.distinct;
        let peer_count = usize::from(rows[0].peer.is_some());
        let udp = totals.udp;
        result["connection_count"] = json!(n);
        result["counts"] = json!({"listen":totals.listen,"established":totals.connected,"udp":udp});
        result["protocol"] = json!(if udp == 0 {
            "tcp"
        } else if udp == n {
            "udp"
        } else {
            "mixed"
        });
        result["process_count"] = json!(pids.unwrap_or(1));
        result["local_port_count"] = json!(ports.unwrap_or(1));
        result["remote_port_count"] = json!(peers.unwrap_or(peer_count));
        if addresses {
            result["local_address_count"] = json!(local.unwrap_or(1));
            result["remote_address_count"] = json!(remote.unwrap_or(peer_count));
        }
        result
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
    let mut f: Filter = serde_json::from_value(args).map_err(|_| bad())?;
    if !f.valid() {
        return Err(bad());
    }
    if let Some(address) = &mut f.address {
        address.make_ascii_lowercase();
    }
    let by_app = f.group_by.as_deref() == Some("app");
    let grouped = by_app || f.group_by.as_deref() == Some("process");
    let limit = f.limit.unwrap_or(20);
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
    let mut apps = HashMap::new();
    let mut groups = BTreeMap::new();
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
        let app = if by_app || f.app_ref.is_some() {
            check()?;
            let app = apps.entry(row.key).or_insert_with(|| {
                (src.identity)(row.key, false)
                    .map(|mut v| v["app"].take())
                    .unwrap_or_default()
            });
            if f.app_ref
                .as_ref()
                .is_some_and(|id| app["app_ref"] != id.as_str())
            {
                continue;
            }
            Some(app)
        } else {
            None
        };
        matched += 1;
        match state {
            Some("listen") => listen += 1,
            Some("established") => established += 1,
            None => udp += 1,
            _ => {}
        }
        if grouped {
            let app = app
                .filter(|_| by_app)
                .and_then(|a| Some((a["app_ref"].as_str()?, &a["name"])));
            let key = app.map_or_else(|| format!("pid:{}", row.key.pid), |(id, _)| id.to_owned());
            let group = groups.entry(key).or_insert_with(|| {
                let owner = match app {
                    Some((id,name)) => json!({"app_ref":id,"name":name}),
                    None => json!({
                        "pid":row.key.pid,"process_ref":reference(p).ok(),"name":p.name.as_ref().ok()
                    }),
                };
                Group { owner, sockets: Vec::new() }
            });
            group.sockets.push(row);
            continue;
        }
        if matched <= f.offset || rows.len() >= limit {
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
    let total = if grouped { groups.len() } else { matched };
    let mut data = json!({"observed_at_ms":now_ms(),"matched":matched,"truncated":total>limit || f.offset>0,
        "next_offset":(f.offset+limit<total).then_some(f.offset+limit),
        "counts":{"listen":listen,"established":established,"udp":udp},
        "coverage":{"scope":"current_user","candidates":keys.len(),"unverified":unverified,
            "unreadable":report.unreadable,"skipped_fds":report.skipped_fds,"limited":report.limited,
            "addresses_included":f.include_addresses}});
    if grouped {
        let mut groups: Vec<_> = groups.into_values().collect();
        groups.sort_by_key(|g| std::cmp::Reverse(g.sockets.len()));
        data["group_by"] = json!(f.group_by);
        data["group_count"] = json!(total);
        data["groups"] = Value::Array(
            groups
                .into_iter()
                .skip(f.offset)
                .take(limit)
                .map(|g| g.summary(f.include_addresses))
                .collect(),
        );
    } else {
        data["connections"] = Value::Array(rows);
    }
    Ok(data)
}
