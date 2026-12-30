pub use pulse_core::{Evidence, Growth};
use pulse_core::{Field, ProcessKey, Timeline, inventory::Inventory};
use serde_json::{Value, json};
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub use pulse_core::demand::{Counters, Network, Slot, now_ms};
type InventorySource = fn(bool, bool, &dyn Fn() -> bool) -> Option<Inventory>;
type Connections = fn(&[ProcessKey], &dyn Fn() -> bool) -> pulse_core::connections::Report;
type Memory = fn(ProcessKey, bool, Instant, &dyn Fn() -> bool) -> Option<Value>;
#[derive(Clone, Copy)]
pub struct Sources {
    pub user_name: fn(u32) -> Option<String>,
    pub owned: fn(ProcessKey) -> bool,
    pub identity: fn(ProcessKey, bool) -> Option<Value>,
    pub gpu: fn() -> Option<u8>,
    pub counters: fn() -> Field<Counters>,
    pub inventory: InventorySource,
    pub memory: Memory,
    pub connections: Connections,
    pub on_query: fn(&str),
}
#[derive(Default)]
pub struct Context {
    pub account: OnceLock<Option<String>>,
    pub trends: Mutex<Timeline>,
    pub sources: Option<Sources>,
    pub inventory: [Slot<Option<Inventory>>; 4],
    pub network: Slot<Result<Network, &'static str>>,
    pub growth: Mutex<Growth>,
    pub memory: Mutex<crate::memory::MemoryCache>,
    pub revoked: AtomicBool,
    pub salt: std::hash::RandomState,
}
impl Context {
    pub fn expire(&self) -> Option<Duration> {
        // Never block the IPC loop behind a slow native inspection.
        let memory = self
            .memory
            .try_lock()
            .ok()
            .and_then(|mut slot| slot.expire());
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
            "first_bytes":self.first_bytes,"last_bytes":self.last_bytes,
            "min_bytes":self.min_bytes,"max_bytes":self.max_bytes,
            "increase_count":self.increases,"decrease_count":self.decreases,
            "delta_bytes":self.delta_bytes,"sustained_growth":self.sustained})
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
