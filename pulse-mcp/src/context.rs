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
#[derive(Clone, Copy)]
pub struct Sources {
    pub owned: fn(ProcessKey) -> bool,
    pub identity: fn(ProcessKey, bool) -> Option<Value>,
    pub gpu: fn() -> Option<u8>,
    pub counters: fn() -> Field<Counters>,
    pub inventory: Inventory,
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
    pub revoked: AtomicBool,
    pub salt: std::hash::RandomState,
}
impl Context {
    pub fn expire(&self) -> Option<Duration> {
        self.inventory
            .iter()
            .filter_map(|s| s.expire(15))
            .chain(self.network.expire(5))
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

#[derive(Default)]
pub struct Growth {
    last: Option<Instant>,
    series: HashMap<ProcessKey, VecDeque<(Instant, u64)>>,
}
impl Growth {
    pub fn observe(&mut self, s: &Snapshot, uid: u32) {
        if let Some(last) = self.last {
            let elapsed = s.begin.saturating_duration_since(last);
            if elapsed < Duration::from_secs(60) {
                return;
            }
            if elapsed > Duration::from_secs(90) {
                self.series.clear()
            }
        }
        self.last = Some(s.begin);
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
                .or_insert_with(|| VecDeque::with_capacity(11));
            if q.len() == 11 {
                q.pop_front();
            }
            q.push_back((s.begin, p.memory.unwrap()));
        }
    }
    pub fn evidence(&self, key: ProcessKey) -> Value {
        let Some(q) = self.series.get(&key).filter(|q| q.len() == 11) else {
            return json!({"status":"warming_up"});
        };
        let (start, base) = q[0];
        let (end, now) = q[10];
        let increases = q
            .iter()
            .zip(q.iter().skip(1))
            .filter(|(a, b)| b.1 > a.1)
            .count();
        let diff = now as i128 - base as i128;
        json!({"status":"ok","samples":q.len(),"span_seconds":(end-start).as_secs(),"increase_count":increases,
            "delta_bytes":diff,"sustained_growth":increases>=8 && diff>=64*1024*1024 && diff*5>=base as i128})
    }
}
