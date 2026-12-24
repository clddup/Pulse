use pulse_core::{Field, Load, Missing, Pages, Process, Snapshot, Start};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

const MAX_ROWS: usize = 50;

#[derive(Clone, Default)]
pub(crate) struct State {
    pub snapshot: Option<Arc<Snapshot>>,
    pub paused: bool,
    pub failed: bool,
    pub period: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    arguments: Value,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Cpu,
    Memory,
    Disk,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    #[serde(default)]
    name: String,
    #[serde(default)]
    sort: Sort,
    #[serde(default = "default_limit")]
    limit: usize,
}
fn default_limit() -> usize {
    10
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    process_ref: String,
}

fn reference(p: &Process) -> Field<String> {
    let start = match p.key.start {
        Start::Mach(n) => format!("m{n}"),
        Start::UnixMicros(n) => format!("u{n}"),
        Start::Temporary(_) => return Err(Missing::Baseline),
    };
    Ok(format!("{}:{}:{start}", p.key.pid, p.key.session))
}

fn field<T: Serialize>(obj: &mut Value, key: &str, value: Field<T>) {
    match value {
        Ok(v) => obj[key] = json!(v),
        Err(e) => {
            obj[key] = Value::Null;
            obj["missing"][key] = json!(e.label());
        }
    }
}

fn disk(p: &Process) -> Field<f64> {
    let [r, w] = p.resources.disk.rate;
    Ok(r? + w?)
}

fn row(p: &Process) -> Value {
    let mut obj = json!({"pid":p.key.pid});
    field(&mut obj, "process_ref", reference(p));
    field(&mut obj, "name", p.name.as_deref().map_err(|e| *e));
    field(&mut obj, "cpu_percent", p.cpu);
    field(&mut obj, "memory_bytes", p.memory);
    field(&mut obj, "disk_bytes_per_sec", disk(p));
    obj
}

fn overview(s: &Snapshot) -> Value {
    let mut obj = json!({"process_count":s.rows.len()});
    field(&mut obj, "cpu_percent", s.cpu.map(Load::busy));
    field(&mut obj, "physical_memory_bytes", s.total);
    field(
        &mut obj,
        "used_memory_estimate_bytes",
        s.pages.and_then(Pages::used),
    );
    field(&mut obj, "swap_used_bytes", s.swap);
    obj
}

fn list(s: &Snapshot, uid: u32, f: Filter) -> Value {
    let needle = f.name.to_lowercase();
    let mut rows: Vec<_> = s
        .rows
        .iter()
        .filter(|p| p.uid == Ok(uid))
        .filter(|p| {
            needle.is_empty()
                || p.name
                    .as_ref()
                    .is_ok_and(|n| n.to_lowercase().contains(&needle))
        })
        .collect();
    let metric = |p: &Process| {
        match f.sort {
            Sort::Cpu => p.cpu,
            Sort::Memory => p.memory.map(|v| v as f64),
            Sort::Disk => disk(p),
        }
        .unwrap_or(f64::NEG_INFINITY)
    };
    rows.sort_unstable_by(|a, b| {
        metric(b)
            .total_cmp(&metric(a))
            .then(a.key.pid.cmp(&b.key.pid))
    });
    json!({"matched":rows.len(),"processes":rows.into_iter().take(f.limit).map(row).collect::<Vec<_>>()})
}

fn details(s: &Snapshot, uid: u32, target: &str) -> Option<Value> {
    let pid = target.split(':').next()?.parse::<i32>().ok()?;
    let p = s
        .rows
        .iter()
        .find(|p| p.uid == Ok(uid) && p.key.pid == pid && reference(p).as_deref() == Ok(target))?;
    let mut obj = row(p);
    field(&mut obj, "rss_bytes", p.rss);
    field(&mut obj, "threads", p.threads);
    let mut ancestors = Vec::new();
    let mut child = p;
    while let Some(parent) = s.parent(child).filter(|p| p.uid == Ok(uid)) {
        if ancestors.len() == MAX_ROWS {
            obj["ancestors_truncated"] = json!(true);
            break;
        }
        ancestors.push(row(parent));
        child = parent;
    }
    let mut children = Vec::new();
    for c in s
        .rows
        .iter()
        .filter(|c| c.uid == Ok(uid) && s.parent(c).is_some_and(|v| v.key == p.key))
    {
        if children.len() == MAX_ROWS {
            obj["children_truncated"] = json!(true);
            break;
        }
        children.push(row(c));
    }
    obj["ancestors"] = json!(ancestors);
    obj["children"] = json!(children);
    Some(obj)
}

impl State {
    pub fn answer(&self, request: &[u8], uid: u32) -> Value {
        let bad = json!({"error":"invalid_arguments"});
        let Ok(call) = serde_json::from_slice::<Call>(request) else {
            return bad;
        };
        if !call.arguments.is_object() {
            return bad;
        }
        let s = self.snapshot.as_deref();
        let status = if self.paused {
            "paused"
        } else if self.failed {
            "sampling_failed"
        } else if let Some(s) = s {
            if s.wall.elapsed().is_ok_and(|age| age <= self.period * 3) {
                "ok"
            } else {
                "stale"
            }
        } else {
            "warming_up"
        };
        let mut result = json!({
            "status":status,
            "sampled_at_ms":s.and_then(|s|s.wall.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|t|t.as_millis()),
            "generation":s.map(|s|s.generation),
            "interval_ms":s.and_then(|s|s.elapsed).map(|t|t.as_millis()),
            "configured_interval_ms":self.period.as_millis(),
        });
        let Some(s) = s.filter(|_| status == "ok") else {
            return result;
        };
        result["data"] = match call.name.as_str() {
            "get_overview" if call.arguments == json!({}) => overview(s),
            "list_processes" => {
                let Ok(f) = serde_json::from_value::<Filter>(call.arguments) else {
                    return bad;
                };
                if !(1..=MAX_ROWS).contains(&f.limit) || f.name.chars().count() > 128 {
                    return bad;
                }
                list(s, uid, f)
            }
            "get_process" => {
                let Ok(t) = serde_json::from_value::<Target>(call.arguments) else {
                    return bad;
                };
                if t.process_ref.is_empty() || t.process_ref.len() > 96 {
                    return bad;
                }
                let Some(obj) = details(s, uid, &t.process_ref) else {
                    result["error"] = json!("process_changed_or_unavailable");
                    return result;
                };
                obj
            }
            _ => return bad,
        };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulse_core::*;
    use std::time::Instant;

    fn state() -> State {
        let at = Instant::now();
        let rows = (1..=65)
            .map(|pid| Process {
                resources: Resources::default(),
                key: ProcessKey {
                    session: 3,
                    pid,
                    start: Start::Mach(pid as u64),
                },
                at,
                name: Ok(format!("tool-{pid}")),
                uid: if pid == 1 || pid == 5 {
                    Ok(0)
                } else if pid == 6 {
                    Err(Missing::Denied)
                } else {
                    Ok(501)
                },
                ppid: Ok(if pid < 4 { pid as u32 - 1 } else { 3 }),
                started: Ok(pid as u64),
                cpu_ns: Ok(1),
                cpu: Err(Missing::Baseline),
                memory: Ok(pid as u64),
                rss: Ok(100),
                threads: Ok(1),
            })
            .collect();
        let raw = Raw {
            resources: Default::default(),
            ticks: Ok(vec![[1, 2, 3, 4]]),
            pages: Err(Missing::Denied),
            total: Ok(4096),
            swap: Ok(0),
            rows: Ok(rows),
        };
        let period = Duration::from_secs(5);
        let s = Snapshot::derive(1, at, SystemTime::now(), raw, None, period).unwrap();
        State {
            snapshot: Some(Arc::new(s)),
            period,
            ..State::default()
        }
    }

    impl State {
        fn ask(&self, name: &str, args: Value) -> Value {
            self.answer(
                &serde_json::to_vec(&json!({"name":name,"arguments":args})).unwrap(),
                501,
            )
        }
    }
    #[test]
    fn limits_scope_and_missing_readings() {
        let state = state();
        let overview = state.ask("get_overview", json!({}));
        assert_eq!(overview["data"]["process_count"], 65);
        assert_eq!(
            overview["data"]["missing"]["used_memory_estimate_bytes"],
            "权限不足"
        );
        let l = state.ask("list_processes", json!({"sort":"memory","name":"TOOL"}));
        assert_eq!(l["data"]["matched"], 62);
        let rows = l["data"]["processes"].as_array().unwrap();
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0]["pid"], 65);
        assert!(rows[0]["cpu_percent"].is_null());
        assert_eq!(rows[0]["missing"]["cpu_percent"], "采样中");
        for args in [
            json!({"limit":0}),
            json!({"limit":51}),
            json!({"sort":"name"}),
            json!({"command":true}),
        ] {
            assert_eq!(
                state.ask("list_processes", args)["error"],
                "invalid_arguments"
            );
        }
        assert!(state.ask("kill", json!({})).get("data").is_none());
    }
    #[test]
    fn relationships_stop_at_uid_and_identity_changes() {
        let mut state = state();
        let args = json!({"process_ref":"3:3:m3"});
        let details = state.ask("get_process", args.clone());
        let d = &details["data"];
        assert_eq!(d["ancestors"].as_array().unwrap().len(), 1);
        assert_eq!(d["ancestors"][0]["pid"], 2);
        assert_eq!(d["children"].as_array().unwrap().len(), 50);
        assert_eq!(d["children"][1]["pid"], 7);
        assert_eq!(d["children_truncated"], true);
        assert!(
            state
                .ask("get_process", json!({"process_ref":"1:3:m1"}))
                .get("data")
                .is_none()
        );
        let s = Arc::get_mut(state.snapshot.as_mut().unwrap()).unwrap();
        s.rows[2].key.start = Start::Mach(123);
        assert_eq!(
            state.ask("get_process", args)["error"],
            "process_changed_or_unavailable"
        );
    }
    #[test]
    fn no_old_rows_when_unavailable() {
        let mut state = state();
        state.paused = true;
        for reason in ["paused", "sampling_failed", "stale", "warming_up"] {
            let answer = state.ask("list_processes", json!({}));
            assert_eq!(answer["status"], reason);
            assert!(answer.get("data").is_none());
            match reason {
                "paused" => {
                    state.paused = false;
                    state.failed = true;
                }
                "sampling_failed" => {
                    state.failed = false;
                    state.period = Duration::ZERO;
                }
                _ => state.snapshot = None,
            }
        }
    }
}
