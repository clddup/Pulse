use pulse_core::{Field, ProcessKey, Snapshot};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

pub type Counters = HashMap<i32, [u64; 2]>;
type Inventory = fn(bool, bool, &dyn Fn() -> bool) -> Option<Value>;
type Connections = fn(&[ProcessKey], &dyn Fn() -> bool) -> pulse_core::connections::Report;
type Memory = fn(ProcessKey, bool, Instant, &dyn Fn() -> bool) -> Option<Value>;
#[derive(Clone, Copy)]
pub struct Sources {
    pub owned: fn(ProcessKey) -> bool,
    pub identity: fn(ProcessKey, bool) -> Option<Value>,
    pub gpu: fn() -> Option<u8>,
    pub counters: fn() -> Field<Counters>,
    pub inventory: Inventory,
    pub memory: Memory,
    pub connections: Connections,
    pub on_query: fn(&str),
}
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// Share one in-flight collection even when the two clients ask for different filters.
pub struct Batch<T> {
    pub start: Instant,
    pub stamp: u64,
    pub data: OnceLock<T>,
}
pub struct Slot<T>(Mutex<Option<Arc<Batch<T>>>>);
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}
impl<T> Slot<T> {
    fn expire(&self, seconds: u64) -> Option<Duration> {
        let mut slot = self.0.lock().unwrap();
        let age = slot.as_ref()?.start.elapsed();
        if let Some(left) = Duration::from_secs(seconds).checked_sub(age) {
            return Some(left);
        }
        let expired = slot.take();
        drop(slot);
        drop(expired);
        None
    }
    pub fn batch(&self, seconds: u64) -> Arc<Batch<T>> {
        let mut cache = self.0.lock().unwrap();
        if cache
            .as_ref()
            .is_none_or(|s| s.start.elapsed() >= Duration::from_secs(seconds))
        {
            *cache = Some(Arc::new(Batch {
                start: Instant::now(),
                stamp: now_ms(),
                data: OnceLock::new(),
            }))
        }
        cache.as_ref().unwrap().clone()
    }
}

#[derive(Default)]
pub struct Context {
    pub sources: Option<Sources>,
    pub inventory: [Slot<Option<Value>>; 4],
    pub network: Slot<Result<Network, &'static str>>,
    pub growth: Mutex<Growth>,
    pub memory: Mutex<Option<MemoryReport>>,
    pub revoked: AtomicBool,
    pub salt: std::hash::RandomState,
}
pub struct MemoryReport {
    pub key: ProcessKey,
    pub with_heap: bool,
    pub started: Instant,
    pub data: Value,
}
pub const MEMORY_TTL: Duration = Duration::from_secs(5);
impl Context {
    pub fn expire(&self) -> Option<Duration> {
        // Never block the IPC loop behind a slow native inspection.
        let memory = self.memory.try_lock().ok().and_then(|mut slot| {
            let left = MEMORY_TTL.checked_sub(slot.as_ref()?.started.elapsed());
            if left.is_none() {
                *slot = None;
            }
            left
        });
        self.inventory
            .iter()
            .filter_map(|s| s.expire(15))
            .chain(self.network.expire(5))
            .chain(memory)
            .min()
    }
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
    pub fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }
}
pub struct Network {
    pub rates: HashMap<ProcessKey, [f64; 2]>,
    pub start: u64,
    pub end: u64,
    pub interval: f64,
}

const GROWTH_SAMPLES: usize = 11;

#[derive(Default)]
pub struct Growth {
    // Each retained identity is updated once per accepted snapshot. Its
    // values cover a contiguous suffix of this one shared timeline.
    times: VecDeque<Instant>,
    series: HashMap<ProcessKey, VecDeque<u64>>,
}

pub struct Evidence {
    pub delta_bytes: i128,
    span_seconds: u64,
    increases: u8,
    sustained: bool,
}

impl Evidence {
    pub fn to_json(&self) -> Value {
        json!({"status":"ok","samples":GROWTH_SAMPLES,"span_seconds":self.span_seconds,
            "increase_count":self.increases,"delta_bytes":self.delta_bytes,"sustained_growth":self.sustained})
    }
}

impl Growth {
    pub fn observe(&mut self, s: &Snapshot, uid: u32) {
        if let Some(&last) = self.times.back() {
            let elapsed = s.begin.saturating_duration_since(last);
            if elapsed < Duration::from_secs(60) {
                return;
            }
            if elapsed > Duration::from_secs(90) {
                self.series.clear();
                self.times.clear();
            }
        }
        if self.times.len() == GROWTH_SAMPLES {
            self.times.pop_front();
        }
        self.times.push_back(s.begin);
        let mut rows: Vec<_> = s
            .rows
            .iter()
            .filter(|p| p.uid == Ok(uid) && p.key.reliable() && p.memory.is_ok())
            .collect();
        rows.sort_unstable_by_key(|p| {
            (
                !self.series.contains_key(&p.key),
                std::cmp::Reverse(p.memory.ok()),
                p.key.pid,
            )
        });
        self.series.retain(|key, _| {
            s.get(*key)
                .is_some_and(|p| p.uid == Ok(uid) && p.memory.is_ok())
        });
        for p in rows.into_iter().take(512) {
            let q = self
                .series
                .entry(p.key)
                .or_insert_with(|| VecDeque::with_capacity(GROWTH_SAMPLES));
            if q.len() == GROWTH_SAMPLES {
                q.pop_front();
            }
            q.push_back(p.memory.unwrap());
        }
    }
    pub fn evidence(&self, key: ProcessKey) -> Value {
        self.summary(key)
            .map_or_else(|| json!({"status":"warming_up"}), |e| e.to_json())
    }
    pub fn summary(&self, key: ProcessKey) -> Option<Evidence> {
        if self.times.len() != GROWTH_SAMPLES {
            return None;
        }
        let q = self
            .series
            .get(&key)
            .filter(|q| q.len() == GROWTH_SAMPLES)?;
        let base = q[0];
        let now = q[GROWTH_SAMPLES - 1];
        let increases = q
            .iter()
            .zip(q.iter().skip(1))
            .filter(|(a, b)| b > a)
            .count() as u8; // At most ten adjacent pairs.
        let diff = now as i128 - base as i128;
        Some(Evidence {
            delta_bytes: diff,
            span_seconds: (self.times[GROWTH_SAMPLES - 1] - self.times[0]).as_secs(),
            increases,
            sustained: increases >= 8 && diff >= 64 * 1024 * 1024 && diff * 5 >= base as i128,
        })
    }
}
