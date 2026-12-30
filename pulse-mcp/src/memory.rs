//! One on-demand comparison per grant. No history of raw reports or extra probes.
use pulse_core::{FOOTPRINT_CATEGORIES, ProcessKey};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const REPORT_TTL: Duration = Duration::from_secs(5);
const COMPARISON_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct MemoryCache {
    report: Option<Report>,
    previous: Option<Observation>,
}

struct Report {
    key: ProcessKey,
    with_heap: bool,
    started: Instant,
    data: Value,
}

struct Observation {
    key: ProcessKey,
    started: Instant,
    at_ms: u64,
    total: i64,
    bytes: [i64; FOOTPRINT_CATEGORIES.len()],
}

impl Observation {
    fn read(key: ProcessKey, started: Instant, data: &Value) -> Option<Self> {
        if !key.reliable() || data["coverage"]["footprint"] != "ok" {
            return None;
        }
        // Only compare two reconciled footprint tables. Snapshot, peak and
        // rounded vmmap figures were taken at different times.
        let table = &data["footprint"];
        let at_ms = table["observed_at_ms"].as_u64()?;
        let total = table["total_bytes"].as_i64()?;
        let categories = table["categories_bytes"].as_object()?;
        let mut bytes = [0; FOOTPRINT_CATEGORIES.len()];
        if categories.len() != bytes.len() || total <= 0 || at_ms == 0 {
            return None;
        }
        let mut sum = 0i64;
        for (name, value) in FOOTPRINT_CATEGORIES.iter().zip(&mut bytes) {
            *value = categories.get(*name)?.as_i64().filter(|v| *v >= 0)?;
            sum = sum.checked_add(*value)?;
        }
        (sum == total).then_some(Self {
            key,
            started,
            at_ms,
            total,
            bytes,
        })
    }

    fn change(&self, old: &Self) -> Option<Value> {
        let span_ms = self.at_ms.checked_sub(old.at_ms)?;
        if self.key != old.key
            || span_ms == 0
            || u128::from(span_ms) >= COMPARISON_TTL.as_millis()
            || self.started.checked_duration_since(old.started)? >= COMPARISON_TTL
        {
            return None;
        }
        let mut change = json!({
            "status":"ok", "from_ms":old.at_ms, "to_ms":self.at_ms,
            "from_total_bytes":old.total, "delta_bytes":self.total-old.total,
            "categories_delta_bytes":{}
        });
        for (i, name) in FOOTPRINT_CATEGORIES.iter().enumerate() {
            change["categories_delta_bytes"][*name] = (self.bytes[i] - old.bytes[i]).into();
        }
        Some(change)
    }
}

impl MemoryCache {
    pub fn cached(&self, key: ProcessKey, with_heap: bool) -> Option<Value> {
        self.report
            .as_ref()
            .filter(|r| {
                r.key == key && r.with_heap == with_heap && r.started.elapsed() < REPORT_TTL
            })
            .map(|r| r.data.clone())
    }

    pub fn record(&mut self, key: ProcessKey, with_heap: bool, started: Instant, data: &mut Value) {
        let current = Observation::read(key, started, data);
        data["footprint_change"] = match &current {
            None => json!({"status":"unavailable"}),
            Some(now) => self
                .previous
                .as_ref()
                .and_then(|old| now.change(old))
                .unwrap_or_else(|| json!({"status":"baseline"})),
        };
        self.previous = current;
        self.report = Some(Report {
            key,
            with_heap,
            started,
            data: data.clone(),
        });
    }

    pub fn expire(&mut self) -> Option<Duration> {
        let now = Instant::now();
        // When both exist they were recorded together. Discard the full
        // response first, keeping only the numeric baseline for the next call.
        if let Some(r) = &self.report {
            let age = now - r.started;
            if age < REPORT_TTL {
                return Some(REPORT_TTL - age);
            }
            self.report = None;
        }
        let age = now - self.previous.as_ref()?.started;
        if age < COMPARISON_TTL {
            return Some(COMPARISON_TTL - age);
        }
        self.previous = None;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulse_core::Start;

    const KEY: ProcessKey = ProcessKey {
        session: 1,
        pid: 23,
        start: Start::Mach(17),
    };
    fn sample(ms: u64, heap: i64, graphics: i64) -> Value {
        json!({"coverage":{"footprint":"ok","heap":"timeout"},
            "footprint":{"observed_at_ms":ms,"total_bytes":heap+graphics,
                "categories_bytes":{"malloc":heap,"graphics":graphics,
                    "stacks":0,"core_services":0,"image_segments_and_dyld":0,
                    "page_tables":0,"other":0,"allocator_metadata":0}}})
    }

    #[test]
    fn compact_baseline_outlives_report_but_expires() {
        let mut cache = MemoryCache::default();
        let now = Instant::now();
        cache.record(KEY, false, now - REPORT_TTL, &mut sample(1000, 60, 40));
        assert!(cache.expire().is_some());
        assert!(cache.report.is_none());
        let mut current = sample(8000, 70, 10);
        cache.record(KEY, true, now, &mut current);
        let c = &current["footprint_change"];
        assert_eq!(c["status"], "ok");
        assert_eq!(c["from_ms"], 1000);
        assert_eq!(c["to_ms"], 8000);
        assert_eq!(c["from_total_bytes"], 100);
        assert_eq!(c["delta_bytes"], -20);
        let d = &c["categories_delta_bytes"];
        assert_eq!(d["malloc"], 10);
        assert_eq!(d["graphics"], -30);
        assert_eq!(
            d.as_object()
                .unwrap()
                .values()
                .map(|v| v.as_i64().unwrap())
                .sum::<i64>(),
            -20
        );
        cache.record(KEY, true, now - COMPARISON_TTL, &mut sample(9000, 1, 1));
        assert!(cache.expire().is_none());
        assert!(cache.report.is_none() && cache.previous.is_none());
    }

    #[test]
    fn never_compare_reused_pids_or_discontinuous_clocks() {
        let now = Instant::now();
        let other = ProcessKey {
            start: Start::Mach(18),
            ..KEY
        };
        for (key, started, ms) in [
            (other, now, 1200),
            (KEY, now, 999),
            (KEY, now, 1000),
            (KEY, now, 601000),
            (KEY, now - COMPARISON_TTL, 1300),
        ] {
            let mut cache = MemoryCache::default();
            cache.record(KEY, false, started, &mut sample(1000, 1, 1));
            let mut current = sample(ms, 2, 4);
            cache.record(key, false, now, &mut current);
            assert_eq!(current["footprint_change"], json!({"status":"baseline"}));
        }
    }

    #[test]
    fn invalid_or_partial_tables_never_count_as_zero() {
        for (field, bad) in [
            ("total_bytes", json!(9)),
            ("categories_bytes", json!({"malloc":4})),
            ("observed_at_ms", Value::Null),
        ] {
            let mut cache = MemoryCache::default();
            let now = Instant::now();
            cache.record(KEY, false, now, &mut sample(1000, 8, 1));
            let mut broken = sample(2000, 2, 2);
            broken["footprint"][field] = bad;
            cache.record(KEY, false, now, &mut broken);
            assert_eq!(broken["footprint_change"], json!({"status":"unavailable"}));
            let mut next = sample(3000, 2, 6);
            cache.record(KEY, false, now, &mut next);
            assert_eq!(next["footprint_change"]["status"], "baseline");
        }
    }
}
