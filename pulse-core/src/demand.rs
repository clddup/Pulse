//! Caller-owned, expiring observation batches. No periodic work or global cache.
//! Keep a separate slot per authorization scope and invalidate it on revocation.
use super::*;
use std::sync::{Arc, Mutex};

pub type Counters = HashMap<i32, [u64; 2]>;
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
    pub fn expire(&self, seconds: u64) -> Option<Duration> {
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

pub struct Network {
    pub readings: HashMap<ProcessKey, Traffic>,
    pub start: u64,
    pub end: u64,
    pub interval: f64,
}

pub fn measure_network(
    s: &Snapshot,
    uid: u32,
    counters: fn() -> Field<Counters>,
    owned: fn(ProcessKey) -> bool,
    active: impl Fn() -> bool,
) -> Result<Network, &'static str> {
    if !active() {
        return Err("cancelled");
    }
    let first = counters().map_err(|m| m.label())?;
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
    let second = counters().map_err(|m| m.label())?;
    let interval = baseline.elapsed();
    let end = now_ms();
    let readings = s
        .rows
        .iter()
        .filter(|p| p.uid == Ok(uid) && p.key.reliable())
        .filter_map(|p| {
            let a = first.get(&p.key.pid)?;
            let b = second.get(&p.key.pid)?;
            if !active() || !owned(p.key) {
                return None;
            }
            let mut traffic = Traffic::sample(*b, 0);
            traffic.derive(Some((Traffic::sample(*a, 0), interval)));
            traffic.combined_rate().ok()?;
            Some((p.key, traffic))
        })
        .collect();
    Ok(Network {
        start,
        end,
        interval: interval.as_secs_f64(),
        readings,
    })
}
