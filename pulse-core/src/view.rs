use crate::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashSet;

/// macOS lists nobody as -2, but uid_t is unsigned.
pub const NOBODY_UID: u32 = u32::MAX - 1;

/// Keep other large UIDs positive. Never use this for lookups or permissions.
pub fn display_uid(uid: u32) -> i64 {
    if uid == NOBODY_UID {
        -2
    } else {
        i64::from(uid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    Name,
    Cpu,
    Memory,
    Threads,
    Pid,
    User,
    Parent,
    Rss,
    Time,
    Start,
    Power,
    Energy,
    Wakes,
    Read,
    Write,
    ReadRate,
    WriteRate,
    Received,
    Sent,
    Download,
    Upload,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Page {
    #[default]
    Cpu,
    Memory,
    Energy,
    Disk,
    Network,
}
impl Page {
    pub const ALL: [Self; 5] = [
        Self::Cpu,
        Self::Memory,
        Self::Energy,
        Self::Disk,
        Self::Network,
    ];
    pub fn title(self) -> &'static str {
        ["CPU", "内存", "能耗", "磁盘", "网络"][self as usize]
    }
    pub fn columns(self) -> [Column; 10] {
        use Column::*;
        match self {
            Self::Cpu => Column::ALL,
            Self::Memory => [
                Name, Memory, Rss, Threads, Pid, User, Cpu, Parent, Time, Start,
            ],
            Self::Energy => [
                Name, Power, Energy, Wakes, Cpu, Pid, User, Time, Threads, Parent,
            ],
            Self::Disk => [
                Name, Write, Read, WriteRate, ReadRate, Pid, User, Cpu, Memory, Parent,
            ],
            Self::Network => [
                Name, Sent, Received, Upload, Download, Pid, User, Cpu, Memory, Parent,
            ],
        }
    }
}
impl Snapshot {
    pub fn processes(&self, uid: Option<u32>) -> impl Iterator<Item = &Process> {
        self.rows
            .iter()
            .filter(move |p| uid.is_none_or(|u| p.uid == Ok(u)))
    }
}
impl Process {
    pub fn name_matches(&self, lower: &str) -> bool {
        lower.is_empty()
            || self.name.as_deref().is_ok_and(|name| {
                if name.is_ascii() {
                    name.as_bytes()
                        .windows(lower.len())
                        .any(|part| part.eq_ignore_ascii_case(lower.as_bytes()))
                } else {
                    name.to_lowercase().contains(lower)
                }
            })
    }
}

pub fn reason(p: &Process, c: Column) -> Option<Missing> {
    match c {
        Column::Name => p.name.as_ref().err().copied(),
        Column::Pid => None,
        Column::Cpu => p.cpu.err(),
        Column::Memory => p.memory.err(),
        Column::Threads => p.threads.err(),
        Column::User => p.uid.err(),
        Column::Parent => p.ppid.err(),
        Column::Rss => p.rss.err(),
        Column::Time => p.cpu_ns.err(),
        Column::Start => p.started.err(),
        Column::Energy | Column::Read | Column::Write | Column::Received | Column::Sent => {
            c.counter(p).err()
        }
        _ => c.rate(p).err(),
    }
}
/// Non-actionable aggregate. The representative key is only for displaying an icon.
pub struct AppTotals {
    pub process: Process,
    pub readable: [usize; Column::Upload as usize + 1],
}
impl AppTotals {
    pub fn new(name: &str, members: &[&Process]) -> Self {
        // Reuse the normal column formatters and comparators. The sample key is
        // for the icon only. Never display its PID, start time or parent.
        let main = members
            .iter()
            .find(|p| p.name.as_deref() == Ok(name))
            .unwrap_or(&members[0]);
        let mut total = (*main).clone();
        total.name = Ok(name.to_owned());
        total.ppid = Err(Missing::Unsupported);
        total.started = Err(Missing::Unsupported);
        let mut readable = [members.len(); Column::Upload as usize + 1];
        // Keep overflows and non-finite readings out of the displayed totals.
        fn finite(a: f64, b: f64) -> Option<f64> {
            (a + b).is_finite().then_some(a + b)
        }
        macro_rules! sum {
            ($column:ident, $add:expr, $($path:tt)+) => {{
                let mut count = 0;
                let mut values = members.iter().filter_map(|p| p.$($path)+.ok())
                    .inspect(|_| count += 1);
                let value = values.next().ok_or(Missing::Unsupported).and_then(|first|
                    values.try_fold(first,$add).ok_or(Missing::Failed));
                readable[Column::$column as usize] = count;
                value
            }}
        }
        total.cpu = sum!(Cpu, finite, cpu);
        total.memory = sum!(Memory, u64::checked_add, memory);
        total.rss = sum!(Rss, u64::checked_add, rss);
        total.threads = sum!(Threads, u32::checked_add, threads);
        total.cpu_ns = sum!(Time, u64::checked_add, cpu_ns);
        let r = &mut total.resources;
        r.power_mw = sum!(Power, finite, resources.power_mw);
        r.energy_nj = sum!(Energy, u64::checked_add, resources.energy_nj);
        r.wakes_per_sec = sum!(Wakes, finite, resources.wakes_per_sec);
        r.disk.bytes =
            sum!(Read, u64::checked_add, resources.disk.bytes.map(|v| v[0])).and_then(|a| {
                sum!(Write, u64::checked_add, resources.disk.bytes.map(|v| v[1])).map(|b| [a, b])
            });
        r.network.bytes = sum!(
            Received,
            u64::checked_add,
            resources.network.bytes.map(|v| v[0])
        )
        .and_then(|a| {
            sum!(
                Sent,
                u64::checked_add,
                resources.network.bytes.map(|v| v[1])
            )
            .map(|b| [a, b])
        });
        r.disk.rate = [
            sum!(ReadRate, finite, resources.disk.rate[0]),
            sum!(WriteRate, finite, resources.disk.rate[1]),
        ];
        r.network.rate = [
            sum!(Download, finite, resources.network.rate[0]),
            sum!(Upload, finite, resources.network.rate[1]),
        ];
        Self {
            process: total,
            readable,
        }
    }
}

impl Column {
    pub const ALL: [Self; 10] = [
        Self::Name,
        Self::Cpu,
        Self::Memory,
        Self::Threads,
        Self::Pid,
        Self::User,
        Self::Parent,
        Self::Rss,
        Self::Time,
        Self::Start,
    ];
    pub fn title(self) -> &'static str {
        [
            "名称",
            "CPU %",
            "内存",
            "线程",
            "PID",
            "用户",
            "PPID",
            "实际内存",
            "CPU 时间",
            "启动时间",
            "平均功率",
            "累计能量",
            "闲置唤醒/秒",
            "读取字节",
            "写入字节",
            "读取/秒",
            "写入/秒",
            "接收字节",
            "发送字节",
            "下载/秒",
            "上传/秒",
        ][self as usize]
    }
    pub fn counter(self, p: &Process) -> Field<u64> {
        let r = &p.resources;
        match self {
            Self::Energy => r.energy_nj,
            Self::Read => Ok(r.disk.bytes?[0]),
            Self::Write => Ok(r.disk.bytes?[1]),
            Self::Received => Ok(r.network.bytes?[0]),
            Self::Sent => Ok(r.network.bytes?[1]),
            _ => Err(Missing::Unsupported),
        }
    }
    pub fn rate(self, p: &Process) -> Field<f64> {
        let r = &p.resources;
        match self {
            Self::Power => r.power_mw,
            Self::Wakes => r.wakes_per_sec,
            Self::ReadRate => r.disk.rate[0],
            Self::WriteRate => r.disk.rate[1],
            Self::Download => r.network.rate[0],
            Self::Upload => r.network.rate[1],
            _ => Err(Missing::Unsupported),
        }
    }
    pub fn cmp(self, a: &Process, b: &Process, desc: bool) -> Ordering {
        fn order<T: PartialOrd>(x: &Field<T>, y: &Field<T>, desc: bool) -> Ordering {
            match (x, y) {
                (Ok(x), Ok(y)) => {
                    let c = x.partial_cmp(y).unwrap_or(Ordering::Equal);
                    if desc { c.reverse() } else { c }
                }
                _ => x.is_err().cmp(&y.is_err()),
            }
        }
        match self {
            Self::Name => order(&a.name, &b.name, desc),
            Self::Cpu => order(&a.cpu, &b.cpu, desc),
            Self::Memory => order(&a.memory, &b.memory, desc),
            Self::Threads => order(&a.threads, &b.threads, desc),
            Self::Pid => order(&Ok(a.key.pid), &Ok(b.key.pid), desc),
            Self::User => order(&a.uid.map(display_uid), &b.uid.map(display_uid), desc),
            Self::Parent => order(&a.ppid, &b.ppid, desc),
            Self::Rss => order(&a.rss, &b.rss, desc),
            Self::Time => order(&a.cpu_ns, &b.cpu_ns, desc),
            Self::Start => order(&a.started, &b.started, desc),
            Self::Read | Self::Write | Self::Received | Self::Sent | Self::Energy => {
                order(&self.counter(a), &self.counter(b), desc)
            }
            _ => order(&self.rate(a), &self.rate(b), desc),
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct TreeRow {
    pub depth: usize,
    pub expanded: Option<bool>,
    pub context: bool,
}

#[derive(Default)]
pub struct View {
    pub keys: Vec<ProcessKey>,
    pub selected: Option<ProcessKey>,
    pub matches: usize,
    pub first_match: Option<ProcessKey>,
    tree: bool,
    outline: Vec<TreeRow>,
    closed: HashSet<ProcessKey>,
    search_closed: HashSet<ProcessKey>,
    searching: bool,
    command_hits: Option<HashSet<ProcessKey>>,
    dirty: bool,
    cache: Option<(u64, String, Option<u32>, Column, bool)>,
}
impl View {
    /// Rebuild even for the same snapshot so folded ancestors of the target reopen.
    pub fn reveal(&mut self, key: ProcessKey) {
        self.selected = Some(key);
        self.dirty = true;
    }

    /// Only process identities cross the command-search boundary, never argv.
    pub fn set_command_hits(&mut self, hits: Option<HashSet<ProcessKey>>) {
        if self.command_hits != hits {
            self.command_hits = hits;
            self.dirty = true;
        }
    }

    pub fn set_tree(&mut self, tree: bool) {
        if self.tree != tree {
            self.tree = tree;
            self.dirty = true;
        }
    }
    pub fn tree_row(&self, index: usize) -> Option<TreeRow> {
        self.outline.get(index).copied()
    }
    pub fn toggle_branch(&mut self, index: usize) {
        let Some(expanded) = self.tree_row(index).and_then(|r| r.expanded) else {
            return;
        };
        let key = self.keys[index];
        self.selected = Some(key);
        let closed = if self.searching {
            &mut self.search_closed
        } else {
            &mut self.closed
        };
        if expanded {
            closed.insert(key);
        } else {
            closed.remove(&key);
        }
        self.dirty = true;
    }

    pub fn refresh(
        &mut self,
        s: &Snapshot,
        query: &str,
        user: Option<u32>,
        sort: Column,
        desc: bool,
    ) -> bool {
        let q = query.trim().to_lowercase();
        let params = (s.generation, q, user, sort, desc);
        if !self.dirty && self.cache.as_ref() == Some(&params) {
            return false;
        }
        let q = &params.1;
        let hits = self.command_hits.as_ref();
        let exact = q
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| q.parse::<i32>().ok())
            .flatten();
        let matches = |p: &Process| {
            if let Some(hits) = hits {
                return hits.contains(&p.key);
            }
            q.is_empty() || Some(p.key.pid) == exact || p.name_matches(q)
        };
        let mut rows: Vec<_> = s
            .processes(user)
            .filter(|p| self.tree || matches(p))
            .collect();
        rows.sort_unstable_by(|a, b| {
            (Some(b.key.pid) == exact)
                .cmp(&(Some(a.key.pid) == exact))
                .then_with(|| sort.cmp(a, b, desc))
                .then_with(|| a.key.pid.cmp(&b.key.pid))
        });
        self.keys.clear();
        self.outline.clear();
        self.closed.retain(|k| s.get(*k).is_some());
        self.search_closed.retain(|k| s.get(*k).is_some());
        if self
            .cache
            .as_ref()
            .is_some_and(|old| old.1 != *q || old.2 != user)
        {
            self.search_closed.clear();
        }
        self.searching = !q.is_empty();
        if self.tree {
            let hits = rows.iter().map(|p| matches(p)).collect();
            self.build_tree(s, &rows, hits, exact);
        } else {
            self.keys.extend(rows.iter().map(|p| p.key));
            self.matches = rows.len();
            self.first_match = self.keys.first().copied();
        }
        self.selected = self.selected.filter(|k| self.keys.contains(k));
        self.cache = Some(params);
        self.dirty = false;
        true
    }

    // Index the already sorted, user-scoped rows once. Appending in this
    // order keeps each sibling group sorted without interleaving subtrees.
    fn build_tree(&mut self, s: &Snapshot, rows: &[&Process], hits: Vec<bool>, exact: Option<i32>) {
        let positions: HashMap<_, _> = rows.iter().enumerate().map(|(i, p)| (p.key, i)).collect();
        let parents: Vec<_> = rows
            .iter()
            .map(|p| positions.get(&s.parent(p)?.key).copied())
            .collect();

        // A search reveals paths to hits, not every sibling of those hits.
        self.matches = hits.iter().filter(|&&hit| hit).count();
        let mut keep = vec![false; rows.len()];
        for (i, &hit) in hits.iter().enumerate() {
            if !hit {
                continue;
            }
            let mut next = Some(i);
            while let Some(j) = next {
                if keep[j] {
                    break;
                }
                keep[j] = true;
                next = parents[j];
            }
        }
        let mut children = vec![Vec::new(); rows.len()];
        let mut stack = Vec::new();
        for (i, &parent) in parents.iter().enumerate() {
            if !keep[i] {
                continue;
            }
            if let Some(j) = parent {
                children[j].push(i);
            } else {
                stack.push((i, 0));
            }
        }
        stack.reverse();
        let closed = if self.searching {
            &mut self.search_closed
        } else {
            &mut self.closed
        };
        // When switching layouts, reveal the selected list item even if its
        // ancestors had been folded. Other branches retain their state.
        if self.dirty
            && let Some(i) = self.selected.and_then(|k| positions.get(&k))
        {
            let mut next = parents[*i];
            while let Some(j) = next {
                closed.remove(&rows[j].key);
                next = parents[j];
            }
        }
        self.first_match = None;
        while let Some((i, depth)) = stack.pop() {
            let key = rows[i].key;
            if hits[i] && (self.first_match.is_none() || Some(key.pid) == exact) {
                self.first_match = Some(key);
            }
            let expanded = (!children[i].is_empty()).then(|| !closed.contains(&key));
            self.keys.push(key);
            self.outline.push(TreeRow {
                depth,
                expanded,
                context: !hits[i],
            });
            if expanded == Some(true) {
                stack.extend(children[i].iter().rev().map(|&j| (j, depth + 1)));
            }
        }
    }
}
