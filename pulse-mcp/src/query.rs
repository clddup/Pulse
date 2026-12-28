use crate::{
    context::*,
    inventory,
    ranking::{self, Filter},
};
use pulse_core::{Field, Load, Missing, Pages, Process, Snapshot, Start};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Instant;
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

const MAX_ROWS: usize = 50;

#[derive(Clone, Default)]
pub(crate) struct State {
    pub ctx: Arc<Context>,
    pub snapshot: Option<Arc<Snapshot>>,
    pub paused: bool,
    pub failed: bool,
    pub period: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Call {
    pub name: String,
    #[serde(default)]
    pub client: String,
    arguments: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    process_ref: String,
    #[serde(default)]
    include: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryTarget {
    process_ref: String,
    include_heap: Option<bool>,
}

pub(crate) fn reference(p: &Process) -> Field<String> {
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

pub(crate) fn row(p: &Process) -> Value {
    let mut obj = json!({"pid":p.key.pid});
    field(&mut obj, "process_ref", reference(p));
    field(&mut obj, "name", p.name.as_deref().map_err(|e| *e));
    field(&mut obj, "cpu_percent", p.cpu);
    field(&mut obj, "memory_bytes", p.memory);
    field(&mut obj, "disk_bytes_per_sec", disk(p));
    let [down, up] = p.resources.network.rate;
    field(&mut obj, "download_bytes_per_sec", down);
    field(&mut obj, "upload_bytes_per_sec", up);
    field(
        &mut obj,
        "network_bytes_per_sec",
        down.and_then(|a| up.map(|b| a + b)),
    );
    field(&mut obj, "power_mw", p.resources.power_mw);
    obj
}

fn overview(s: &Snapshot, ctx: &Context) -> Value {
    let mut obj = json!({"process_count":s.rows.len()});
    field(&mut obj, "cpu_percent", s.cpu.map(Load::busy));
    field(&mut obj, "physical_memory_bytes", s.total);
    field(
        &mut obj,
        "used_memory_estimate_bytes",
        s.pages.and_then(Pages::used),
    );
    field(&mut obj, "swap_used_bytes", s.swap);
    let r = s.resources;
    let gpu = ctx.sources.and_then(|src| (src.gpu)());
    obj["gpu"] =
        json!(gpu.map(|v| json!({"percent":v,"source":"IOAccelerator","observed_at_ms":now_ms()})));
    obj["battery"] = json!(
        r.battery
            .map(|b| json!({"percent":b.percent,"ac":b.ac,"charging":b.charging}))
    );
    obj["network"] = json!({"scope":"active_en_interfaces"});
    obj["disk"] = json!({});
    for (key, names, rates) in [
        (
            "disk",
            ["read_bytes_per_sec", "write_bytes_per_sec"],
            r.disk.rate,
        ),
        (
            "network",
            ["download_bytes_per_sec", "upload_bytes_per_sec"],
            r.network.rate,
        ),
    ] {
        for (name, value) in names.into_iter().zip(rates) {
            field(&mut obj[key], name, value);
        }
    }
    let capability = |ok| if ok { "available" } else { "unavailable" };
    obj["capabilities"] = json!({"gpu":if gpu.is_some(){"available"}else{"unsupported"},"process_gpu":"unsupported",
        "identity":"enabled","inventory":"enabled","connections":capability(ctx.sources.is_some()),"memory_breakdown":capability(ctx.sources.is_some()),"battery":capability(r.battery.is_some()),
        "disk":capability(r.disk.rate.iter().all(Result::is_ok)),"network":capability(r.network.rate.iter().all(Result::is_ok))});
    obj
}

pub(crate) fn lookup<'a>(s: &'a Snapshot, uid: u32, target: &str) -> Option<&'a Process> {
    let pid = target.split(':').next()?.parse::<i32>().ok()?;
    s.rows
        .iter()
        .find(|p| p.uid == Ok(uid) && p.key.pid == pid && reference(p).as_deref() == Ok(target))
}

fn memory(
    s: &Snapshot,
    uid: u32,
    t: MemoryTarget,
    ctx: &Context,
    deadline: Instant,
) -> Result<Value, Value> {
    let changed = || json!({"error":"process_changed_or_unavailable"});
    let p = lookup(s, uid, &t.process_ref).ok_or_else(changed)?;
    let src = ctx.sources.ok_or_else(|| json!({"status":"unsupported"}))?;
    let valid = || ctx.active() && (src.owned)(p.key);
    if !valid() {
        return Err(changed());
    }
    let with_heap = t.include_heap.unwrap_or(true);
    let mut slot = ctx
        .memory
        .try_lock()
        .map_err(|_| json!({"status":"busy"}))?;
    let mut data = if let Some(r) = slot
        .as_ref()
        .filter(|r| r.key == p.key && r.with_heap == with_heap && r.started.elapsed() < MEMORY_TTL)
    {
        let mut data = r.data.clone();
        data["cached"] = json!(true);
        data
    } else {
        let started = Instant::now();
        let until = deadline
            .checked_sub(Duration::from_millis(150))
            .filter(|v| *v > started)
            .ok_or_else(|| json!({"status":"timeout"}))?;
        let mut data =
            (src.memory)(p.key, with_heap, until, &|| ctx.active()).ok_or_else(changed)?;
        if !valid() {
            return Err(changed());
        }
        *slot = Some(MemoryReport {
            key: p.key,
            with_heap,
            started,
            data: data.clone(),
        });
        data["cached"] = json!(false);
        data
    };
    drop(slot);
    data["process_ref"] = json!(t.process_ref);
    data["pid"] = json!(p.key.pid);
    field(&mut data, "memory_bytes", p.memory);
    field(&mut data, "rss_bytes", p.rss);
    data["memory_growth"] = ctx.growth.lock().unwrap().evidence(p.key);
    Ok(data)
}

fn details(s: &Snapshot, uid: u32, t: &Target, ctx: &Context) -> Option<Value> {
    let p = lookup(s, uid, &t.process_ref)?;
    let mut obj = row(p);
    if t.include.iter().any(|v| v == "identity") {
        obj["identity"] = (ctx.sources?.identity)(p.key, true)?;
    }
    if t.include.iter().any(|v| v == "memory_growth") {
        obj["memory_growth"] = ctx.growth.lock().unwrap().evidence(p.key);
    }
    let [r, w] = p.resources.disk.rate;
    field(&mut obj, "read_bytes_per_sec", r);
    field(&mut obj, "write_bytes_per_sec", w);
    field(&mut obj, "wakeups_per_sec", p.resources.wakes_per_sec);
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
    obj["ancestors"] = Value::Array(ancestors);
    obj["children"] = Value::Array(children);
    Some(obj)
}

impl State {
    // Even if two slow requests are pending the snapshot remains readable.
    pub fn busy(&self, call: Call) -> Value {
        if call.name == "get_overview" {
            let mut cached = self.clone();
            cached.ctx = Arc::default();
            let mut v = cached.answer(call, 0, Instant::now());
            if v["status"] == "ok" {
                v["data"]["capabilities"]["gpu"] = json!("busy");
            }
            return v;
        }
        json!({"status":"busy"})
    }

    pub fn slow(&self, c: &Call) -> bool {
        match c.name.as_str() {
            "list_services"
            | "list_startup_items"
            | "get_memory_breakdown"
            | "list_connections" => true,
            "get_process" => c.arguments.get("include").is_some(),
            "list_processes" => {
                c.arguments.get("app_ref").is_some()
                    || c.arguments["group_by"] == "app"
                    || matches!(
                        c.arguments["sort"].as_str(),
                        Some("upload" | "download" | "network")
                    )
            }
            "get_overview" => self.ctx.sources.is_some(),
            _ => false,
        }
    }

    pub fn answer(&self, call: Call, uid: u32, deadline: Instant) -> Value {
        let bad = json!({"error":"invalid_arguments"});
        if !call.arguments.is_object()
            || call
                .arguments
                .as_object()
                .is_some_and(|o| o.values().any(Value::is_null))
        {
            return bad;
        }
        if !self.paused && matches!(call.name.as_str(), "list_services" | "list_startup_items") {
            return inventory::list(
                self,
                uid,
                call.name == "list_startup_items",
                call.arguments,
                deadline,
            );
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
            "get_overview" if call.arguments == json!({}) => overview(s, &self.ctx),
            "list_connections" => {
                match crate::connections::list(s, uid, call.arguments, &self.ctx, deadline) {
                    Ok(data) => data,
                    Err(e) => return e,
                }
            }
            "get_memory_breakdown" => {
                let Ok(t) = serde_json::from_value::<MemoryTarget>(call.arguments) else {
                    return bad;
                };
                if t.process_ref.is_empty() || t.process_ref.len() > 96 {
                    return bad;
                }
                match memory(s, uid, t, &self.ctx, deadline) {
                    Ok(data) => data,
                    Err(e) => return e,
                }
            }
            "list_processes" => {
                let Ok(f) = serde_json::from_value::<Filter>(call.arguments) else {
                    return bad;
                };
                match ranking::list(s, uid, f, &self.ctx, deadline) {
                    Ok(v) => v,
                    Err(e) => return e,
                }
            }
            "get_process" => {
                let Ok(t) = serde_json::from_value::<Target>(call.arguments) else {
                    return bad;
                };
                if t.process_ref.is_empty()
                    || t.process_ref.len() > 96
                    || t.include.len() > 2
                    || (t.include.len() == 2 && t.include[0] == t.include[1])
                    || t.include
                        .iter()
                        .any(|v| !matches!(v.as_str(), "memory_growth" | "identity"))
                {
                    return bad;
                }
                let Some(obj) = details(s, uid, &t, &self.ctx) else {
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
                Call {
                    name: name.to_owned(),
                    arguments: args,
                    client: String::new(),
                },
                501,
                Instant::now() + Duration::from_secs(2),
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
    fn memory_cache_is_scoped_and_never_replaces_new_snapshot_metrics() {
        let mut st = state();
        let name = "get_memory_breakdown";
        let args = json!({"process_ref":"3:3:m3"});
        assert_eq!(st.ask(name, args.clone())["status"], "unsupported");
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(Sources {
            memory: |key, heap, deadline, active| {
                assert!(active() && deadline > Instant::now());
                Some(json!({"footprint":{"total_bytes":key.pid},"requested":heap}))
            },
            ..sources()
        });
        let first = st.ask(name, args.clone());
        assert_eq!(first["data"]["cached"], false);
        assert_eq!(first["data"]["requested"], true);
        let snap = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
        snap.rows[2].memory = Ok(900);
        let second = st.ask(name, args.clone());
        assert_eq!(second["data"]["cached"], true);
        assert_eq!(second["data"]["memory_bytes"], 900);
        assert_eq!(second["data"]["rss_bytes"], 100);
        assert_eq!(second["data"]["footprint"]["total_bytes"], 3);
        let fast = st.ask(name, json!({"process_ref":"3:3:m3","include_heap":false}));
        assert_eq!(fast["data"]["cached"], false);
        assert_eq!(fast["data"]["requested"], false);
        let other = st.ask(name, json!({"process_ref":"2:3:m2","include_heap":false}));
        assert_eq!(other["data"]["cached"], false);
        assert_eq!(other["data"]["footprint"]["total_bytes"], 2);
        {
            let mut slot = st.ctx.memory.lock().unwrap();
            assert_eq!(st.ask(name, args.clone())["status"], "busy");
            slot.as_mut().unwrap().started -= MEMORY_TTL;
        }
        st.ctx.expire();
        assert!(st.ctx.memory.lock().unwrap().is_none());
        st.paused = true;
        assert_eq!(st.ask(name, args.clone())["status"], "paused");
        st.paused = false;
        st.period = Duration::ZERO;
        assert_eq!(st.ask(name, args)["status"], "stale");
    }

    #[test]
    fn memory_requires_current_owned_reference_even_for_cached_results() {
        let mut st = state();
        let name = "get_memory_breakdown";
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(Sources {
            memory: |key, _, _, _| {
                assert_eq!(key.pid, 3);
                Some(
                    json!({"coverage":{"footprint":"unavailable","heap":"skipped"},"footprint":null,"heap":null}),
                )
            },
            ..sources()
        });
        let args = json!({"process_ref":"3:3:m3"});
        let partial = st.ask(name, args.clone());
        assert_eq!(partial["data"]["coverage"]["footprint"], "unavailable");
        assert!(partial["data"]["footprint"].is_null());
        assert_eq!(partial["data"]["memory_bytes"], 3);
        for target in ["1:3:m1", "6:3:m6", "4:3:m4", "3:3:m45", "3:2:m3"] {
            assert_eq!(
                st.ask(name, json!({"process_ref":target}))["error"],
                "process_changed_or_unavailable"
            );
        }
        for bad in [
            json!({"pid":3}),
            json!({"process_ref":"3:3:m3","include_heap":null}),
            json!({"process_ref":"3:3:m3","include_heap":1}),
            json!({"process_ref":"3:3:m3","extra":true}),
        ] {
            assert_eq!(st.ask(name, bad)["error"], "invalid_arguments");
        }
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(Sources {
            owned: |_| false,
            ..sources()
        });
        assert_eq!(
            st.ask(name, args.clone())["error"],
            "process_changed_or_unavailable"
        );
        st.ctx.revoke();
        assert!(st.ask(name, args).get("data").is_none());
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

    fn sources() -> Sources {
        Sources {
            on_query: |_| {},
            gpu: || Some(25),
            counters: || panic!("unexpected network query"),
            owned: |key| key.pid != 4,
            memory: |_, _, _, _| unreachable!(),
            connections: |_, _| unreachable!(),
            identity: |key, _| match key.pid {
                2 | 3 => Some(json!({"app":{"name":"Foo","app_ref":"a"}})),
                4 => Some(json!({"app":{"name":"Foo","app_ref":"b"}})),
                _ => None,
            },
            inventory: |startup, system, _| {
                (!system).then(||json!({"items":[
                {"scope":"user","label":"z","pid":4,"state":"running"},
                {"scope":"user","label":"a","pid":3,"state":"running"}],"skipped":0,"checked":[if startup{"login"}else{"service"}]}))
            },
        }
    }
    #[test]
    fn connections_report_counts_and_include_addresses_unless_excluded() {
        use pulse_core::connections::{Report, Socket};
        let mut st = state();
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(Sources {
            connections: |keys, active| {
                assert!(active());
                assert!(
                    keys.iter()
                        .all(|k| !matches!(k.pid, 1 | 5 | 6) && k.reliable())
                );
                let key = *keys.iter().find(|k| k.pid == 3).unwrap();
                let listener = Socket {
                    key,
                    generation: 99,
                    fd: 55,
                    local: "0.0.0.0".parse().unwrap(),
                    port: 8080,
                    peer: None,
                    tcp: Some(1),
                };
                let stream = Socket {
                    local: "192.0.2.23".parse().unwrap(),
                    tcp: Some(4),
                    peer: Some(("203.0.113.10".parse().unwrap(), 443)),
                    fd: 56,
                    ..listener
                };
                let udp = Socket {
                    local: "::1".parse().unwrap(),
                    tcp: None,
                    port: 9999,
                    fd: 57,
                    ..listener
                };
                // Even an unexpected identity from the source must not escape.
                let wrong = |pid| Socket {
                    key: ProcessKey {
                        pid,
                        start: Start::Mach(pid as u64),
                        ..key
                    },
                    ..listener
                };
                Report {
                    rows: vec![listener, stream, udp, wrong(1), wrong(4)],
                    unreadable: 2,
                    skipped_fds: 3,
                    limited: true,
                }
            },
            ..sources()
        });
        let ask = |args| st.ask("list_connections", args)["data"].take();
        let all = ask(json!({"limit":1}));
        assert_eq!(all["matched"], 3);
        assert_eq!(all["truncated"], true);
        assert_eq!(all["counts"], json!({"listen":1,"established":1,"udp":1}));
        assert_eq!(all["coverage"]["unverified"], 1);
        assert_eq!(all["coverage"]["limited"], true);
        assert_eq!(all["coverage"]["skipped_fds"], 3);
        assert_eq!(all["coverage"]["unreadable"], 2);
        assert_eq!(all["connections"].as_array().unwrap().len(), 1);
        let l = &all["connections"][0];
        assert_eq!(l["local_scope"], "wildcard");
        assert_eq!(l["local_address"], "0.0.0.0");
        assert_eq!(l.get("remote_address"), Some(&Value::Null));
        assert_eq!(l["process_ref"], "3:3:m3");
        assert!(l.get("fd").is_none() && l.get("generation").is_none());
        let a = ask(json!({"name":"ToOl-3","remote_port":443,"protocol":"tcp","family":"ipv4"}));
        assert_eq!(a["matched"], 1);
        assert_eq!(a["connections"][0]["state"], "established");
        assert_eq!(a["coverage"]["addresses_included"], true);
        assert_eq!(a["connections"][0]["local_address"], "192.0.2.23");
        assert_eq!(a["connections"][0]["remote_address"], "203.0.113.10");
        let hidden = ask(json!({"remote_port":443,"include_addresses":false}));
        assert_eq!(hidden["coverage"]["addresses_included"], false);
        assert_eq!(hidden["connections"][0]["remote_port"], 443);
        for token in [
            "local_address",
            "remote_address",
            "203.0.113.10",
            "192.0.2.23",
        ] {
            assert!(!hidden.to_string().contains(token));
        }
        let b = ask(
            json!({"process_ref":"3:3:m3","state":"established","local_port":8080,"include_addresses":true}),
        );
        assert_eq!(b["coverage"]["candidates"], 1);
        assert_eq!(b["matched"], 1);
        assert_eq!(b["connections"][0]["remote_address"], "203.0.113.10");
        let c = ask(json!({"family":"ipv6","protocol":"udp"}));
        assert_eq!(c["matched"], 1);
        assert_eq!(c["connections"][0]["local_scope"], "loopback");
        assert_eq!(c["connections"][0]["local_address"], "::1");
        assert!(c["connections"][0]["state"].is_null());
        assert_eq!(ask(json!({"local_port":443}))["matched"], 0);
    }

    #[test]
    fn connections_reject_invalid_filters_or_unavailable_owners_before_reading() {
        let mut st = state();
        let tool = "list_connections";
        assert_eq!(st.ask(tool, json!({}))["status"], "unsupported");
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(sources());
        for args in [
            json!({"pid":3}),
            json!({"process_ref":""}),
            json!({"local_port":0}),
            json!({"remote_port":65536}),
            json!({"protocol":"udp","state":"listen"}),
            json!({"state":"maybe"}),
            json!({"family":"any"}),
            json!({"protocol":"icmp"}),
            json!({"limit":0}),
            json!({"limit":51}),
            json!({"name":" "}),
            json!({"include_addresses":1}),
            json!({"include_addresses":null}),
        ] {
            assert_eq!(st.ask(tool, args)["error"], "invalid_arguments");
        }
        for target in ["1:3:m1", "4:3:m4", "6:3:m6", "3:3:m45", "3:2:m3"] {
            assert_eq!(
                st.ask(tool, json!({"process_ref":target}))["error"],
                "process_changed_or_unavailable"
            );
        }
        let call = Call {
            name: tool.into(),
            client: String::new(),
            arguments: json!({}),
        };
        assert!(st.slow(&call));
        assert!(st.answer(call, 501, Instant::now()).get("data").is_none());
        st.paused = true;
        assert_eq!(st.ask(tool, json!({}))["status"], "paused");
        st.paused = false;
        st.ctx.revoke();
        assert!(st.ask(tool, json!({})).get("data").is_none());
    }

    #[test]
    fn application_identity_and_members() {
        let mut st = state();
        let args = json!({"name":"foo","group_by":"app","sort":"memory"});
        let id = json!({"process_ref":"3:3:m3","include":["identity"]});
        let ctx = Arc::get_mut(&mut st.ctx).unwrap();
        ctx.sources = Some(sources());
        let result = st.ask("list_processes", args);
        let apps = result["data"]["applications"].as_array().unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0]["memory_bytes"], 5);
        assert_eq!(apps[0]["member_count"], 2);
        assert_eq!(apps[1]["member_count"], 1);
        assert_eq!(
            st.ask("list_processes", json!({"app_ref":"a"}))["data"]["matched"],
            2
        );
        assert_eq!(
            st.ask("get_process", id)["data"]["identity"]["app"]["app_ref"],
            "a"
        );
        assert_eq!(
            st.ask(
                "list_processes",
                json!({"sort":"memory_growth","group_by":"app"})
            )["error"],
            "invalid_arguments"
        );
    }
    #[test]
    fn service_filters_paging_and_partial_sources() {
        let mut st = state();
        let args = json!({"scope":"all","limit":1});
        let ctx = Arc::get_mut(&mut st.ctx).unwrap();
        ctx.sources = Some(sources());
        let page = st.ask("list_services", args);
        assert_eq!(page["coverage"]["complete"], false);
        assert_eq!(page["data"]["items"][0]["process_ref"], "3:3:m3");
        let cursor = &page["data"]["next_cursor"];
        let next = st.ask(
            "list_services",
            json!({"scope":"all","limit":1,"cursor":cursor}),
        );
        assert_eq!(next["data"]["items"][0]["label"], "z");
        assert!(next["data"]["items"][0].get("process_ref").is_none());
        assert_eq!(
            st.ask("list_services", json!({"limit":1,"cursor":cursor}))["status"],
            "cursor_expired"
        );
        assert_eq!(
            st.ask("list_startup_items", json!({"state":"running"}))["error"],
            "invalid_arguments"
        );
        st.period = Duration::ZERO;
        let stale = st.ask("list_services", json!({}));
        assert_eq!(stale["status"], "ok");
        assert!(stale["data"]["items"][0].get("process_ref").is_none());
        st.paused = true;
        assert_eq!(st.ask("list_startup_items", json!({}))["status"], "paused");
    }
    #[test]
    fn bounded_ranking_keeps_ties_and_reports_full_coverage() {
        let mut st = state();
        let s = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
        for p in &mut s.rows {
            p.memory = Ok(42);
        }
        s.rows[64].memory = Ok(43);
        let result = st.ask("list_processes", json!({"sort":"memory","limit":3}));
        let data = &result["data"];
        assert_eq!(data["matched"], 62);
        let ids: Vec<_> = data["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["pid"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, [65, 2, 3]);
        let result = st.ask("list_processes", json!({"sort":"cpu","limit":1}));
        assert_eq!(result["data"]["matched"], 62);
        assert_eq!(result["data"]["coverage"]["readable"], 0);
        assert_eq!(result["data"]["processes"][0]["pid"], 2);
    }
    #[test]
    fn growth_uses_only_the_contiguous_suffix_for_a_late_arrival() {
        let mut st = state();
        let s = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
        let key = s.rows[2].key;
        let mut growth = crate::context::Growth::default();
        s.rows[2].memory = Err(Missing::Denied);
        growth.observe(s, 501);
        for i in 0..11 {
            assert_eq!(growth.evidence(key)["status"], "warming_up");
            s.begin += Duration::from_secs(65);
            s.rows[2].memory = Ok(100 - i);
            growth.observe(s, 501);
            growth.observe(s, 501); // A duplicate snapshot must not advance the window.
        }
        let evidence = growth.evidence(key);
        assert_eq!(evidence["span_seconds"], 650);
        assert_eq!(evidence["delta_bytes"], -10);
        assert_eq!(evidence["increase_count"], 0);
        s.begin += Duration::from_secs(60);
        s.rows[2].memory = Err(Missing::Denied);
        growth.observe(s, 501);
        assert_eq!(growth.evidence(key)["status"], "warming_up");
        assert_eq!(growth.evidence(s.rows[3].key)["span_seconds"], 645);
    }
    #[test]
    fn growth_needs_a_contiguous_window_and_a_stable_key() {
        let mut st = state();
        let args = json!({"sort":"memory_growth"});
        assert_eq!(
            st.ask("list_processes", args.clone())["status"],
            "warming_up"
        );
        for i in 0..11 {
            let s = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
            s.begin += Duration::from_secs(60);
            if i == 0 {
                s.rows[3].memory = Err(Missing::Denied);
            } else {
                s.rows[3].memory = Ok(42);
            }
            s.rows[2].memory = Ok((100 + i * 8) * 1024 * 1024);
            st.ctx.growth.lock().unwrap().observe(s, 501);
        }
        let result = st.ask("list_processes", args.clone());
        assert_eq!(result["data"]["matched"], 61);
        assert_eq!(result["data"]["coverage"]["eligible"], 62);
        let row = &result["data"]["processes"][0];
        assert_eq!(row["pid"], 3);
        assert_eq!(row["memory_growth"]["sustained_growth"], true);
        assert_eq!(row["growth_bytes"], row["memory_growth"]["delta_bytes"]);
        assert_eq!(row["memory_growth"]["span_seconds"], 600);
        let s = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
        let mut key = s.rows[2].key;
        key.start = Start::Mach(123);
        assert_eq!(
            st.ctx.growth.lock().unwrap().evidence(key)["status"],
            "warming_up"
        );
        s.begin += Duration::from_secs(91);
        st.ctx.growth.lock().unwrap().observe(s, 501);
        assert_eq!(st.ask("list_processes", args)["status"], "warming_up");
    }
    #[test]
    fn measured_network_is_shared_and_counter_resets_are_excluded() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        use std::sync::atomic::Ordering::SeqCst;
        let mut st = state();
        let ctx = Arc::get_mut(&mut st.ctx).unwrap();
        ctx.sources = Some(Sources {
            counters: || {
                let i = CALLS.fetch_add(1, SeqCst) as u64;
                Ok([
                    (2, [100 - i, 10]),
                    (3, [100 + i, 20 + i]),
                    (4, [30, 99 + i]),
                    (5, [30, 200 + i]),
                ]
                .into())
            },
            ..sources()
        });
        let a = std::thread::scope(|scope| {
            let h = scope.spawn(|| st.ask("list_processes", json!({"sort":"upload"})));
            let b = st.ask("list_processes", json!({"sort":"download"}));
            assert_eq!(b["data"]["matched"], 1);
            h.join().unwrap()
        });
        assert_eq!(a["data"]["processes"][0]["pid"], 3);
        assert!(
            a["data"]["processes"][0]["missing"]
                .get("network_bytes_per_sec")
                .is_none()
        );
        assert_eq!(CALLS.load(SeqCst), 2);
    }
    #[test]
    fn overview_and_fast_rankings_use_the_snapshot() {
        let mut st = state();
        Arc::get_mut(&mut st.ctx).unwrap().sources = Some(sources());
        let s = Arc::get_mut(st.snapshot.as_mut().unwrap()).unwrap();
        s.resources.network.rate = [Ok(90.), Ok(10.)];
        s.rows[1].resources.network.rate = [Ok(12.), Ok(33.)];
        s.rows[2].resources.power_mw = Ok(56.);
        let a = st.ask("get_overview", json!({}));
        assert_eq!(a["data"]["gpu"]["percent"], 25);
        assert!(a["data"]["battery"].is_null());
        assert_eq!(a["data"]["network"]["download_bytes_per_sec"], 90.);
        for (sort, pid) in [("power", 3), ("network", 2)] {
            let b = st.ask("list_processes", json!({"sort":sort}));
            assert_eq!(b["data"]["matched"], 1);
            assert_eq!(b["data"]["processes"][0]["pid"], pid);
        }
    }
}
