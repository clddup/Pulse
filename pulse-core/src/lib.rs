mod subtree;
pub use subtree::ResourceTotals;
pub mod demand;
mod history;
pub mod inventory;
pub mod roles;
pub use history::*;
pub mod connections;
mod monitor;
mod resources;
pub use resources::*;
mod view;
pub use monitor::*;
use std::{
    collections::HashMap,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime},
};
pub use view::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    Baseline,
    Denied,
    Unsupported,
    Failed,
    Stale,
    Gone,
    Changed,
}
impl Missing {
    pub fn label(self) -> &'static str {
        match self {
            Self::Baseline => "采样中",
            Self::Denied => "权限不足",
            Self::Unsupported => "不支持",
            Self::Failed => "采集失败",
            Self::Stale => "已过期",
            Self::Gone => "进程已退出",
            Self::Changed => "目标已变化",
        }
    }
}
/// Darwin process names: short names live in the row, longer ones share immutable storage.
pub use smol_str::SmolStr as ProcessName;

pub type Field<T> = Result<T, Missing>;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Start {
    Mach(u64),
    UnixMicros(u64),
    Temporary(u64),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcessKey {
    pub session: u64,
    pub pid: i32,
    pub start: Start,
}
impl ProcessKey {
    pub fn reliable(self) -> bool {
        !matches!(self.start, Start::Temporary(_))
    }
}

#[derive(Debug, Clone)]
pub struct Process {
    pub resources: Resources,
    pub key: ProcessKey,
    pub at: Instant,
    pub name: Field<ProcessName>,
    pub uid: Field<u32>,
    pub ppid: Field<u32>,
    pub started: Field<u64>,
    pub cpu_ns: Field<u64>,
    pub cpu: Field<f64>,
    pub memory: Field<u64>,
    pub rss: Field<u64>,
    pub threads: Field<u32>,
}
impl Process {
    /// A PPID alone isn't an identity. Require an older, identifiable process
    /// in the same session. Strictly increasing start times also preclude cycles.
    fn accepts_parent(&self, parent: &Process) -> bool {
        self.key.session == parent.key.session
            && self.key.reliable()
            && parent.key.reliable()
            && self.key.pid != parent.key.pid
            && parent.key.pid > 0
            && self.ppid == Ok(parent.key.pid as u32)
            && matches!((parent.started, self.started), (Ok(a), Ok(b)) if a < b)
    }
    pub fn partial(&self) -> bool {
        self.name.is_err()
            || self.started.is_err()
            || self.uid.is_err()
            || self.ppid.is_err()
            || self.memory.is_err()
            || self.rss.is_err()
            || self.threads.is_err()
            || self.cpu_ns.is_err()
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Load {
    pub user: f64,
    pub system: f64,
    pub idle: f64,
}
impl Load {
    pub fn busy(self) -> f64 {
        100. - self.idle
    }
}
// Raw order in each tuple: user, nice, system, idle.
pub type Ticks = Vec<[u32; 4]>;
pub fn load(prev: &Ticks, now: &Ticks) -> Field<Load> {
    if prev.len() != now.len() {
        return Err(Missing::Baseline);
    }
    let mut delta = [0u64; 4];
    for (a, b) in prev.iter().zip(now) {
        for i in 0..4 {
            delta[i] += u64::from(b[i].checked_sub(a[i]).ok_or(Missing::Baseline)?);
        }
    }
    let [u, n, s, i] = delta;
    let total = u + n + s + i;
    if total == 0 {
        return Err(Missing::Baseline);
    }
    let pct = 100. / total as f64;
    Ok(Load {
        user: (u + n) as f64 * pct,
        system: s as f64 * pct,
        idle: i as f64 * pct,
    })
}
#[derive(Debug, Clone, Copy)]
pub struct Pages {
    pub internal: u64,
    pub purgeable: u64,
    pub wired: u64,
    pub compressed: u64,
    pub size: u64,
}
impl Pages {
    pub fn bytes(self, pages: u64) -> Field<u64> {
        pages
            .checked_mul(self.size)
            .filter(|_| self.size > 0)
            .ok_or(Missing::Failed)
    }
    pub fn used(self) -> Field<u64> {
        self.bytes(
            self.internal
                .checked_sub(self.purgeable)
                .and_then(|v| v.checked_add(self.wired))
                .and_then(|v| v.checked_add(self.compressed))
                .ok_or(Missing::Failed)?,
        )
    }
}
pub struct Raw {
    pub resources: SystemResources,
    pub ticks: Field<Ticks>,
    pub pages: Field<Pages>,
    pub total: Field<u64>,
    pub swap: Field<u64>,
    pub rows: Field<Vec<Process>>,
}
pub trait Source: Send + 'static {
    fn read(&mut self, generation: u64) -> Raw;
    /// Only machine metrics. Must not enumerate processes.
    fn read_system(&mut self) -> Raw;
}
#[derive(Default)]
struct Readings {
    threads: Option<usize>,
    power: Option<f64>,
    power_count: usize,
    network_count: usize,
}

pub struct Snapshot {
    pub resources: SystemResources,
    /// Actual distance to a usable counter baseline, not the configured timer.
    pub elapsed: Option<Duration>,
    pub generation: u64,
    pub begin: Instant,
    pub end: Instant,
    pub wall: SystemTime,
    pub ticks: Field<Ticks>,
    pub cpu: Field<Load>,
    pub pages: Field<Pages>,
    pub total: Field<u64>,
    pub swap: Field<u64>,
    pub rows: Vec<Process>,
    pub index: HashMap<ProcessKey, usize>,
    parents: OnceLock<Vec<Option<usize>>>,
    readings: OnceLock<Readings>,
    pub partial: usize,
}
impl Snapshot {
    pub fn logical_cores(&self) -> Field<usize> {
        self.ticks.as_ref().map(Vec::len).map_err(|e| *e)
    }

    // Published snapshots are immutable. Fold the extra counts into the
    // trend's power pass, then share them with the UI and MCP.
    fn readings(&self) -> &Readings {
        self.readings.get_or_init(|| {
            let mut totals = Readings::default();
            for p in &self.rows {
                if let Ok(n) = p.threads {
                    *totals.threads.get_or_insert(0) += n as usize;
                }
                if let Ok(mw) = p.resources.power_mw {
                    *totals.power.get_or_insert(0.) += mw;
                    totals.power_count += 1;
                }
                totals.network_count += usize::from(p.resources.network.bytes.is_ok());
            }
            totals
        })
    }

    pub fn readable_threads(&self) -> Option<usize> {
        self.readings().threads
    }

    pub fn readable_network_count(&self) -> usize {
        self.readings().network_count
    }

    /// Scope of the energy chart, independent of the table's filters.
    pub fn readable_power(&self) -> (Option<f64>, usize) {
        let totals = self.readings();
        (totals.power, totals.power_count)
    }

    /// Keep machine counters and their original timestamps without retaining
    /// process identities or a table-sized allocation after the window closes.
    pub fn system_only(&self) -> Self {
        Self {
            resources: SystemResources::default(),
            elapsed: self.elapsed,
            generation: self.generation,
            begin: self.begin,
            end: self.end,
            wall: self.wall,
            ticks: self.ticks.clone(),
            cpu: self.cpu,
            pages: self.pages,
            total: self.total,
            swap: self.swap,
            rows: Vec::new(),
            index: HashMap::new(),
            parents: OnceLock::new(),
            readings: OnceLock::new(),
            partial: 0,
        }
    }
    pub fn get(&self, key: ProcessKey) -> Option<&Process> {
        self.index.get(&key).map(|i| &self.rows[*i])
    }
    pub fn parent(&self, p: &Process) -> Option<&Process> {
        let i = *self.index.get(&p.key)?;
        let parents = self.parents.get_or_init(|| self.parent_indices());
        self.rows.get(parents[i]?)
    }
    // Build once on demand, not in the sampling loop. The inspector and the
    // tree must agree even when a PID was reused or a sample is incomplete.
    fn parent_indices(&self) -> Vec<Option<usize>> {
        let mut by_pid = HashMap::with_capacity(self.rows.len());
        for (i, p) in self.rows.iter().enumerate() {
            by_pid
                .entry(p.key.pid)
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
        let mut links: Vec<_> = self
            .rows
            .iter()
            .map(|p| {
                let pid = i32::try_from(p.ppid.ok()?).ok()?;
                by_pid.get(&pid).copied().flatten()
            })
            .collect();
        // Remove leaves from the raw PPID graph. Only vertices in cycles
        // remain, including self-links. Do this before filtering by age.
        let mut degree = vec![0usize; links.len()];
        for &parent in links.iter().flatten() {
            degree[parent] += 1;
        }
        let mut leaves: Vec<_> = (0..links.len()).filter(|&i| degree[i] == 0).collect();
        while let Some(i) = leaves.pop() {
            if let Some(j) = links[i] {
                degree[j] -= 1;
                if degree[j] == 0 {
                    leaves.push(j);
                }
            }
        }
        for (i, link) in links.iter_mut().enumerate() {
            *link = link.filter(|&j| degree[i] == 0 && self.rows[i].accepts_parent(&self.rows[j]));
        }
        links
    }
    pub fn derive(
        generation: u64,
        begin: Instant,
        wall: SystemTime,
        raw: Raw,
        prev: Option<&Self>,
        period: Duration,
    ) -> Field<Self> {
        let prev = prev.filter(|old| {
            let dt = begin.saturating_duration_since(old.begin);
            !dt.is_zero()
                && dt <= 3 * period
                && wall
                    .duration_since(old.wall)
                    .is_ok_and(|d| d.abs_diff(dt) < Duration::from_millis(500))
        });
        let mut rows = raw.rows?;
        let mut resources = raw.resources;
        resources
            .derive(prev.map(|old| (&old.resources, begin.saturating_duration_since(old.begin))));
        let mut index = HashMap::with_capacity(rows.len());
        let mut partial = 0;
        for (i, p) in rows.iter_mut().enumerate() {
            index.insert(p.key, i);
            partial += p.partial() as usize;
            // CPU and resource counters share one identity lookup and interval.
            let baseline = prev
                .filter(|_| p.key.reliable())
                .and_then(|o| o.get(p.key))
                .and_then(|old| {
                    let dt = p.at.saturating_duration_since(old.at);
                    (!dt.is_zero() && dt <= 3 * period).then_some((old, dt))
                });
            p.resources
                .derive(baseline.map(|(old, dt)| (&old.resources, dt)));
            p.cpu = p.cpu_ns.and_then(|ns| {
                let (old, dt) = baseline.ok_or(Missing::Baseline)?;
                let diff = ns
                    .checked_sub(old.cpu_ns.map_err(|_| Missing::Baseline)?)
                    .ok_or(Missing::Baseline)?;
                Ok(100. * diff as f64 / dt.as_nanos() as f64)
            });
        }
        let cpu = raw.ticks.as_ref().map_err(|e| *e).and_then(|now| {
            let old = prev
                .and_then(|o| o.ticks.as_ref().ok())
                .ok_or(Missing::Baseline)?;
            load(old, now)
        });
        Ok(Self {
            resources,
            elapsed: prev.map(|old| begin.duration_since(old.begin)),
            generation,
            begin,
            end: Instant::now(),
            wall,
            ticks: raw.ticks,
            cpu,
            pages: raw.pages,
            total: raw.total,
            swap: raw.swap,
            rows,
            index,
            parents: OnceLock::new(),
            readings: OnceLock::new(),
            partial,
        })
    }
}
pub mod confirmation;
