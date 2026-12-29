use crate::{
    context::*,
    query::{State, reference, row},
};
use pulse_core::{AppTotals, Column, Process, Snapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::{collections::BTreeMap, time::Instant};

#[derive(Default, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Cpu,
    Memory,
    Disk,
    Download,
    Upload,
    Network,
    Power,
    Energy,
    Wakeups,
    Threads,
    Rss,
    CpuTime,
    Read,
    Write,
    ReadRate,
    WriteRate,
    Received,
    Sent,
    MemoryGrowth,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(default)]
    name: String,
    pid: Option<i32>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    sort: Sort,
    #[serde(default = "default_limit")]
    limit: usize,
    app_ref: Option<String>,
    group_by: Option<String>,
}
fn default_limit() -> usize {
    10
}

fn measure(
    s: &Snapshot,
    uid: u32,
    ctx: &Context,
    deadline: Instant,
) -> Result<Network, &'static str> {
    let src = ctx.sources.ok_or("unsupported")?;
    pulse_core::demand::measure_network(s, uid, src.counters, src.owned, || {
        ctx.active() && Instant::now() < deadline
    })
}

fn measurement(net: &Network) -> Value {
    json!({"source":"on_demand","from_ms":net.start,"to_ms":net.end,"interval_ms":net.interval*1000.})
}

pub(crate) fn network_row(
    s: &Snapshot,
    p: &Process,
    uid: u32,
    ctx: &Context,
    deadline: Instant,
) -> Value {
    if p.resources.network.rate.iter().all(Result::is_ok) {
        let mut data = row(p);
        data["measurement"] =
            json!({"source":"snapshot","interval_ms":s.elapsed.map(|v|v.as_millis())});
        return data;
    }
    let batch = ctx.network.batch(5);
    match batch.data.get_or_init(|| measure(s, uid, ctx, deadline)) {
        Ok(net) if net.readings.contains_key(&p.key) => {
            let mut data = observed_row(p, net);
            data["measurement"] = measurement(net);
            data
        }
        result => {
            let mut data = row(p);
            data["measurement"] = json!({"source":"on_demand","status":"unavailable",
                "reason":result.as_ref().err().copied().unwrap_or("no_verified_reading")});
            data
        }
    }
}

fn observed_row(p: &Process, net: &Network) -> Value {
    let mut observed = p.clone();
    observed.resources.network = net.readings.get(&p.key).copied().unwrap_or_default();
    row(&observed)
}
// Wire names only. Sorting and aggregation use the same typed columns as the GUI.
const METRICS: [(&str, Option<Column>); Sort::MemoryGrowth as usize] = {
    use Column::*;
    [
        ("cpu_percent", Some(Cpu)),
        ("memory_bytes", Some(Memory)),
        ("disk_bytes_per_sec", None),
        ("download_bytes_per_sec", Some(Download)),
        ("upload_bytes_per_sec", Some(Upload)),
        ("network_bytes_per_sec", None),
        ("power_mw", Some(Power)),
        ("energy_j", Some(Energy)),
        ("wakeups_per_sec", Some(Wakes)),
        ("threads", Some(Threads)),
        ("rss_bytes", Some(Rss)),
        ("cpu_time_ns", Some(Time)),
        ("read_bytes", Some(Read)),
        ("write_bytes", Some(Write)),
        ("read_bytes_per_sec", Some(ReadRate)),
        ("write_bytes_per_sec", Some(WriteRate)),
        ("received_bytes", Some(Received)),
        ("sent_bytes", Some(Sent)),
    ]
};

struct Ranked<'a> {
    process: Cow<'a, Process>,
    evidence: Option<Evidence>,
    group: Option<Value>,
}
impl<'a> Ranked<'a> {
    fn new(p: &'a Process, net: Option<&Network>, evidence: Option<Evidence>) -> Self {
        let mut process = Cow::Borrowed(p);
        if let Some(net) = net {
            process.to_mut().resources.network =
                net.readings.get(&p.key).copied().unwrap_or_default();
        }
        Self {
            process,
            evidence,
            group: None,
        }
    }
    fn aggregate(app: Value, members: Vec<Self>) -> Self {
        let refs: Vec<_> = members.iter().map(|m| m.process.as_ref()).collect();
        let total = AppTotals::new(app["name"].as_str().unwrap_or_default(), &refs);
        let mut obj = json!({"app_ref":app["app_ref"],"name":app["name"],"bundle_id":app["bundle_id"],"member_count":members.len(),
            "members":refs.iter().take(5).filter_map(|p|reference(p).ok()).collect::<Vec<_>>()});
        crate::query::metrics(&mut obj, &total.process);
        for (index, (key, col)) in METRICS.iter().enumerate() {
            let count = match col {
                Some(c) => total.readable[*c as usize],
                None => members.iter().filter(|m| m.readable(index)).count(),
            };
            obj["readable"][*key] = json!(count);
        }
        Self {
            process: Cow::Owned(total.process),
            evidence: None,
            group: Some(obj),
        }
    }
    fn extra(&self, index: usize) -> Option<f64> {
        match index {
            i if i == Sort::Disk as usize => self.process.resources.disk.combined_rate().ok(),
            i if i == Sort::Network as usize => self.process.resources.network.combined_rate().ok(),
            _ => self.evidence.as_ref().map(|e| e.delta_bytes as f64),
        }
    }
    fn readable(&self, index: usize) -> bool {
        match METRICS.get(index).and_then(|m| m.1) {
            Some(c) => pulse_core::reason(&self.process, c).is_none(),
            None => self.extra(index).is_some(),
        }
    }
    fn output(self, grouped: bool, state: &State) -> Value {
        if let Some(group) = self.group {
            return group;
        }
        let p = self.process.as_ref();
        let mut v = row(p);
        v["role"] = json!(state.roles.get(p));
        if grouped {
            v["ungrouped"] = json!(true)
        }
        if let Some(e) = self.evidence {
            v["growth_bytes"] = json!(e.delta_bytes);
            v["memory_growth"] = e.to_json();
        }
        v
    }
}

pub fn list(
    s: &Snapshot,
    uid: u32,
    f: Filter,
    state: &State,
    deadline: Instant,
) -> Result<Value, Value> {
    let ctx = &state.ctx;
    let grouped = f.group_by.as_deref() == Some("app");
    let by_app = grouped || f.app_ref.is_some();
    if !(1..=50).contains(&f.limit)
        || f.offset > 100_000
        || f.pid.is_some_and(|pid| pid <= 0 || grouped)
        || f.name.chars().count() > 128
        || f.group_by
            .as_deref()
            .is_some_and(|g| !matches!(g, "app" | "process"))
        || f.app_ref
            .as_ref()
            .is_some_and(|r| r.is_empty() || r.len() > 96)
        || (grouped && (f.app_ref.is_some() || f.sort == Sort::MemoryGrowth))
    {
        return Err(json!({"error":"invalid_arguments"}));
    }
    if by_app && ctx.sources.is_none() {
        return Err(json!({"status":"unsupported"}));
    }
    let mut data = json!({});
    let needle = f.name.to_lowercase();
    let totals = matches!(f.sort, Sort::Received | Sort::Sent);
    let network = totals || matches!(f.sort, Sort::Network | Sort::Upload | Sort::Download);
    let matches: Vec<_> = s
        .processes(Some(uid))
        .filter(|p| f.pid.is_none_or(|pid| pid == p.key.pid))
        .filter(|p| grouped || p.name_matches(&needle))
        .collect();
    let batch;
    let on_demand = if network
        && !matches.is_empty()
        && !matches.iter().any(|p| {
            if totals {
                p.resources.network.bytes.is_ok()
            } else {
                p.resources.network.rate.iter().all(Result::is_ok)
            }
        }) {
        batch = ctx.network.batch(5);
        let net = batch
            .data
            .get_or_init(|| measure(s, uid, ctx, deadline))
            .as_ref()
            .map_err(|reason| json!({"status":"unavailable","reason":reason}))?;
        data["measurement"] = measurement(net);
        Some(net)
    } else {
        if network {
            data["measurement"] =
                json!({"source":"snapshot","interval_ms":s.elapsed.map(|t|t.as_millis())})
        }
        None
    };
    let index = f.sort as usize;
    let (metric, column) = METRICS
        .get(index)
        .copied()
        .unwrap_or(("growth_bytes", None));
    let mut groups = BTreeMap::new();
    let keep = f.limit + f.offset;
    let mut rows = Vec::with_capacity((keep * 2).min(matches.len()));
    let order = |a: &Ranked, b: &Ranked| {
        let cmp = match column {
            Some(c) => c.cmp(&a.process, &b.process, true),
            None => {
                let value = |v: &Ranked| v.extra(index).unwrap_or(f64::NEG_INFINITY);
                value(b).total_cmp(&value(a))
            }
        };
        let pid = |v: &Ranked| v.group.is_none().then_some(v.process.key.pid);
        cmp.then_with(|| pid(a).cmp(&pid(b)))
    };
    let require_score = !matches!(f.sort, Sort::Cpu | Sort::Memory | Sort::Disk);
    let mut total = 0;
    let mut readable = 0;
    let mut ungrouped = 0;
    for p in matches {
        if !ctx.active() || Instant::now() >= deadline {
            return Err(json!({"status":"timeout"}));
        }
        let app = if by_app {
            let info = ctx
                .sources
                .and_then(|src| (src.identity)(p.key, false))
                .unwrap_or_default();
            if let Some(r) = &f.app_ref
                && info["app"]["app_ref"] != r.as_str()
            {
                continue;
            }
            info["app"].clone()
        } else {
            Value::Null
        };
        if grouped
            && !needle.is_empty()
            && !app["name"]
                .as_str()
                .or_else(|| p.name.as_deref().ok())
                .is_some_and(|v| v.to_lowercase().contains(&needle))
        {
            continue;
        }
        total += 1;
        let evidence = if f.sort == Sort::MemoryGrowth {
            ctx.growth.lock().unwrap().summary(p.key)
        } else {
            None
        };
        let v = Ranked::new(p, on_demand, evidence);
        if v.readable(index) {
            readable += 1;
        }
        if grouped {
            if let Some(id) = app["app_ref"].as_str() {
                groups
                    .entry(id.to_owned())
                    .or_insert_with(|| (app, Vec::new()))
                    .1
                    .push(v);
                continue;
            }
            ungrouped += 1;
        }
        rows.push(v);
        // The top K of any prefix are the only candidates needed later.
        // App grouping must still see every member before ranking.
        if !grouped && rows.len() == 2 * keep {
            rows.select_nth_unstable_by(keep, order);
            rows.truncate(keep);
        }
    }
    if grouped {
        rows.extend(groups.into_values().map(|(a, m)| Ranked::aggregate(a, m)));
        data["ungrouped"] = json!(ungrouped);
        data["group_by"] = json!("outer_app_bundle");
    }
    if require_score {
        rows.retain(|v| v.readable(index));
        if total > 0 && readable == 0 {
            return Err(
                json!({"status":if f.sort==Sort::MemoryGrowth{"warming_up"}else{"unavailable"},"metric":metric,"eligible":total}),
            );
        }
    }
    if total == 0 && f.app_ref.is_some() && needle.is_empty() {
        return Err(json!({"status":"app_changed_or_unavailable"}));
    }
    rows.sort_by(order);
    data["coverage"] = json!({"eligible":total,"readable":readable});
    let matched = if grouped {
        rows.len()
    } else if require_score {
        readable
    } else {
        total
    };
    data["matched"] = json!(matched);
    data["metric"] = json!(metric);
    data["next_offset"] = json!((keep < matched).then_some(keep));
    data[if grouped { "applications" } else { "processes" }] = Value::Array(
        rows.into_iter()
            .skip(f.offset)
            .take(f.limit)
            .map(|v| v.output(grouped, state))
            .collect(),
    );
    Ok(data)
}
