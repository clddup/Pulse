pub use pulse_core::{Evidence, Growth};
use pulse_core::{Field, ProcessKey, Timeline};
use serde_json::{Value, json};
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub use pulse_core::demand::{Counters, Network, Slot, now_ms};
type Inventory = fn(bool, bool, &dyn Fn() -> bool) -> Option<Value>;
type Connections = fn(&[ProcessKey], &dyn Fn() -> bool) -> pulse_core::connections::Report;
type Memory = fn(ProcessKey, bool, Instant, &dyn Fn() -> bool) -> Option<Value>;
#[derive(Clone, Copy)]
pub struct Sources {
    pub user_name: fn(u32) -> Option<String>,
    pub owned: fn(ProcessKey) -> bool,
    pub identity: fn(ProcessKey, bool) -> Option<Value>,
    pub gpu: fn() -> Option<u8>,
    pub counters: fn() -> Field<Counters>,
    pub inventory: Inventory,
    pub memory: Memory,
    pub connections: Connections,
    pub on_query: fn(&str),
}
#[derive(Default)]
pub struct Context {
    pub account: OnceLock<Option<String>>,
    pub trends: Mutex<Timeline>,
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
pub trait EvidenceJson {
    fn to_json(&self) -> Value;
}
impl EvidenceJson for Evidence {
    fn to_json(&self) -> Value {
        json!({"status":"ok","samples":pulse_core::GROWTH_SAMPLES,"span_seconds":self.span_seconds,
            "increase_count":self.increases,"delta_bytes":self.delta_bytes,"sustained_growth":self.sustained})
    }
}

pub trait GrowthJson {
    fn evidence(&self, key: ProcessKey) -> Value;
}
impl GrowthJson for Growth {
    fn evidence(&self, key: ProcessKey) -> Value {
        self.summary(key)
            .map_or_else(|| json!({"status":"warming_up"}), |e| e.to_json())
    }
}
