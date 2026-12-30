use super::*;

/// Disjoint physical footprint buckets, in the native reader's counter order.
pub const FOOTPRINT_CATEGORIES: [&str; 8] = [
    "malloc",
    "allocator_metadata",
    "graphics",
    "core_services",
    "stacks",
    "page_tables",
    "image_segments_and_dyld",
    "other",
];

#[derive(Clone, Copy, Debug)]
pub struct Traffic {
    pub bytes: Field<[u64; 2]>,
    pub rate: [Field<f64>; 2],
    pub source: u64,
}

impl Default for Traffic {
    fn default() -> Self {
        Self::missing(Missing::Unsupported)
    }
}

impl Traffic {
    pub fn combined_rate(&self) -> Field<f64> {
        Ok(self.rate[0]? + self.rate[1]?)
    }

    pub fn missing(why: Missing) -> Self {
        Self {
            bytes: Err(why),
            rate: [Err(why); 2],
            source: 0,
        }
    }
    pub fn sample(bytes: [u64; 2], source: u64) -> Self {
        Self {
            bytes: Ok(bytes),
            rate: [Err(Missing::Baseline); 2],
            source,
        }
    }
    pub(crate) fn derive(&mut self, old: Option<(Self, Duration)>) {
        self.rate = std::array::from_fn(|i| {
            let now = self.bytes?[i];
            let (prev, dt) = old
                .filter(|(p, _)| p.source == self.source)
                .ok_or(Missing::Baseline)?;
            delta(now, prev.bytes.map_err(|_| Missing::Baseline)?[i], dt)
        });
    }
}

fn delta(now: u64, last: u64, dt: Duration) -> Field<f64> {
    if dt.is_zero() {
        return Err(Missing::Baseline);
    }
    Ok(now.checked_sub(last).ok_or(Missing::Baseline)? as f64 / dt.as_secs_f64())
}

#[derive(Clone, Copy, Debug)]
pub struct Resources {
    pub disk: Traffic,
    pub network: Traffic,
    pub energy_nj: Field<u64>,
    pub power_mw: Field<f64>,
    pub wakeups: Field<u64>,
    pub wakes_per_sec: Field<f64>,
}
impl Default for Resources {
    fn default() -> Self {
        Self {
            disk: Traffic::default(),
            network: Traffic::default(),
            energy_nj: Err(Missing::Unsupported),
            power_mw: Err(Missing::Unsupported),
            wakeups: Err(Missing::Unsupported),
            wakes_per_sec: Err(Missing::Unsupported),
        }
    }
}
impl Resources {
    pub(super) fn derive(&mut self, previous: Option<(&Self, Duration)>) {
        self.disk.derive(previous.map(|(p, d)| (p.disk, d)));
        self.network.derive(previous.map(|(p, d)| (p.network, d)));
        let diff = |value: Field<u64>, counter: fn(&Self) -> Field<u64>| {
            let now = value?;
            let (old, dt) = previous.ok_or(Missing::Baseline)?;
            delta(now, counter(old).map_err(|_| Missing::Baseline)?, dt)
        };
        self.power_mw = diff(self.energy_nj, |p| p.energy_nj).map(|v| v / 1e6);
        self.wakes_per_sec = diff(self.wakeups, |p| p.wakeups);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Battery {
    pub percent: i32,
    pub ac: bool,
    pub charging: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemResources {
    pub disk: Traffic,
    pub network: Traffic,
    pub battery: Option<Battery>,
}

impl SystemResources {
    pub(super) fn derive(&mut self, previous: Option<(&Self, Duration)>) {
        self.disk.derive(previous.map(|(p, d)| (p.disk, d)));
        self.network.derive(previous.map(|(p, d)| (p.network, d)));
    }
}
