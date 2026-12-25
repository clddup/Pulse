use crate::{
    context::*,
    query::{reference, row},
};
use pulse_core::{Process, Snapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Cpu,
    Memory,
    Disk,
    Upload,
    Download,
    Network,
    Power,
    MemoryGrowth,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(default)]
    name: String,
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
    let active = || ctx.active() && Instant::now() < deadline;
    let first = (src.counters)().map_err(|m| m.label())?;
    let baseline = Instant::now();
    let start = now_ms();
    for _ in 0..10 {
        if !active() {
            return Err("cancelled");
        }
        std::thread::sleep(Duration::from_millis(50))
    }
    if !active() {
        return Err("cancelled");
    }
    let second = (src.counters)().map_err(|m| m.label())?;
    let interval = baseline.elapsed().as_secs_f64();
    let end = now_ms();
    let rates = s
        .rows
        .iter()
        .filter(|p| p.uid == Ok(uid) && p.key.reliable())
        .filter_map(|p| {
            let a = first.get(&p.key.pid)?;
            let b = second.get(&p.key.pid)?;
            if !active() || !(src.owned)(p.key) {
                return None;
            }
            Some((
                p.key,
                [
                    b[0].checked_sub(a[0])? as f64 / interval,
                    b[1].checked_sub(a[1])? as f64 / interval,
                ],
            ))
        })
        .collect();
    Ok(Network {
        start,
        end,
        interval,
        rates,
    })
}
const FIELDS: [&str; 7] = [
    "cpu_percent",
    "memory_bytes",
    "disk_bytes_per_sec",
    "download_bytes_per_sec",
    "upload_bytes_per_sec",
    "network_bytes_per_sec",
    "power_mw",
];

// Do not allocate JSON trees for hundreds of unreturned process rows.
struct Ranked<'a> {
    process: Option<&'a Process>,
    values: [Option<f64>; 7],
    evidence: Option<Evidence>,
    group: Option<Value>,
}
impl<'a> Ranked<'a> {
    fn new(p: &'a Process, net: Option<&Network>, evidence: Option<Evidence>) -> Self {
        let [down, up] = if let Some(net) = net {
            net.rates
                .get(&p.key)
                .map_or([None, None], |[a, b]| [Some(*a), Some(*b)])
        } else {
            p.resources.network.rate.map(Result::ok)
        };
        let [read, write] = p.resources.disk.rate;
        Self {
            process: Some(p),
            values: [
                p.cpu.ok(),
                p.memory.ok().map(|n| n as f64),
                read.ok().zip(write.ok()).map(|(a, b)| a + b),
                down,
                up,
                down.zip(up).map(|(a, b)| a + b),
                p.resources.power_mw.ok(),
            ],
            evidence,
            group: None,
        }
    }
    fn aggregate(app: Value, members: Vec<Self>) -> Self {
        let mut obj = json!({"app_ref":app["app_ref"],"name":app["name"],"bundle_id":app["bundle_id"],"member_count":members.len(),
            "members":members.iter().take(5).filter_map(|m|reference(m.process?).ok()).collect::<Vec<_>>()});
        let values = std::array::from_fn(|i| {
            let iter = members.iter().filter_map(|m| m.values[i]);
            let n = iter.clone().count();
            obj["readable"][FIELDS[i]] = json!(n);
            let sum = (n > 0).then(|| iter.sum::<f64>());
            obj[FIELDS[i]] = if i == 1 {
                json!(sum.map(|n| n as u64))
            } else {
                json!(sum)
            };
            sum
        });
        Self {
            process: None,
            values,
            evidence: None,
            group: Some(obj),
        }
    }
    fn score(&self, index: usize) -> Option<f64> {
        if index == 7 {
            return Some(self.evidence.as_ref()?.delta_bytes as f64);
        }
        self.values[index]
    }
    fn output(self, grouped: bool, measured: bool) -> Value {
        let Some(p) = self.process else {
            return self.group.unwrap();
        };
        let mut v = row(p);
        if grouped {
            v["ungrouped"] = json!(true)
        }
        if measured {
            for (k, rate) in FIELDS[3..6].iter().zip(&self.values[3..6]) {
                v[k] = json!(rate);
                if let Some(m) = v.get_mut("missing").and_then(Value::as_object_mut) {
                    m.remove(*k);
                }
            }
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
    ctx: &Context,
    deadline: Instant,
) -> Result<Value, Value> {
    let grouped = f.group_by.as_deref() == Some("app");
    let by_app = grouped || f.app_ref.is_some();
    if !(1..=50).contains(&f.limit)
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
    let network = matches!(f.sort, Sort::Network | Sort::Upload | Sort::Download);
    let matches: Vec<_> = s
        .rows
        .iter()
        .filter(|p| p.uid == Ok(uid))
        .filter(|p| {
            grouped
                || needle.is_empty()
                || p.name
                    .as_ref()
                    .is_ok_and(|n| n.to_lowercase().contains(&needle))
        })
        .collect();
    let batch;
    let on_demand = if network
        && !matches.is_empty()
        && !matches
            .iter()
            .any(|p| p.resources.network.rate.iter().all(Result::is_ok))
    {
        batch = ctx.network.batch(5);
        let net = batch
            .data
            .get_or_init(|| measure(s, uid, ctx, deadline))
            .as_ref()
            .map_err(|reason| json!({"status":"unavailable","reason":reason}))?;
        data["measurement"] = json!({"source":"on_demand","from_ms":net.start,"to_ms":net.end,"interval_ms":net.interval*1000.});
        Some(net)
    } else {
        if network {
            data["measurement"] =
                json!({"source":"snapshot","interval_ms":s.elapsed.map(|t|t.as_millis())})
        }
        None
    };
    let index = match f.sort {
        Sort::Cpu => 0,
        Sort::Memory => 1,
        Sort::Disk => 2,
        Sort::Download => 3,
        Sort::Upload => 4,
        Sort::Network => 5,
        Sort::Power => 6,
        Sort::MemoryGrowth => 7,
    };
    let metric = FIELDS.get(index).copied().unwrap_or("growth_bytes");
    let mut groups = BTreeMap::new();
    let mut rows = Vec::with_capacity(f.limit * 2);
    let score = |v: &Ranked| v.score(index).unwrap_or(f64::NEG_INFINITY);
    let order = |a: &Ranked, b: &Ranked| {
        score(b).total_cmp(&score(a)).then(
            a.process
                .map(|p| p.key.pid)
                .cmp(&b.process.map(|p| p.key.pid)),
        )
    };
    let require_score = network || matches!(f.sort, Sort::Power | Sort::MemoryGrowth);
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
        if v.score(index).is_some() {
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
        if !grouped && rows.len() == 2 * f.limit {
            rows.select_nth_unstable_by(f.limit, order);
            rows.truncate(f.limit);
        }
    }
    if grouped {
        rows.extend(groups.into_values().map(|(a, m)| Ranked::aggregate(a, m)));
        data["ungrouped"] = json!(ungrouped);
        data["group_by"] = json!("outer_app_bundle");
    }
    if require_score {
        rows.retain(|v| v.score(index).is_some());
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
    data["matched"] = json!(if grouped {
        rows.len()
    } else if require_score {
        readable
    } else {
        total
    });
    rows.truncate(f.limit);
    data[if grouped { "applications" } else { "processes" }] = Value::Array(
        rows.into_iter()
            .map(|v| v.output(grouped, on_demand.is_some()))
            .collect(),
    );
    Ok(data)
}
