//! Current snapshot only. Aggregates are data, never actionable process identities.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResourceTotals {
    pub members: usize,
    pub cpu: Option<f64>,
    pub cpu_readable: usize,
    pub memory: Option<u64>,
    pub memory_readable: usize,
    pub threads: Option<u64>,
    pub threads_readable: usize,
}

impl ResourceTotals {
    pub fn sum<'a>(rows: impl IntoIterator<Item = &'a Process>) -> Self {
        let mut t = Self {
            members: 0,
            cpu: Some(0.),
            cpu_readable: 0,
            memory: Some(0),
            memory_readable: 0,
            threads: Some(0),
            threads_readable: 0,
        };
        for p in rows {
            t.members += 1;
            if let Ok(v) = p.cpu
                && v.is_finite()
                && v >= 0.
            {
                t.cpu_readable += 1;
                t.cpu = t.cpu.map(|sum| sum + v).filter(|v| v.is_finite());
            }
            if let Ok(v) = p.memory {
                t.memory_readable += 1;
                t.memory = t.memory.and_then(|sum| sum.checked_add(v));
            }
            if let Ok(v) = p.threads {
                t.threads_readable += 1;
                t.threads = t.threads.and_then(|sum| sum.checked_add(v.into()));
            }
        }
        if t.cpu_readable == 0 {
            t.cpu = None;
        }
        if t.memory_readable == 0 {
            t.memory = None;
        }
        if t.threads_readable == 0 {
            t.threads = None;
        }
        t
    }
}

impl Snapshot {
    /// Include the root. In a restricted view, never follow edges through another account.
    pub fn subtree(&self, root: ProcessKey, uid: Option<u32>) -> Option<ResourceTotals> {
        let i = *self.index.get(&root)?;
        let allowed = |i: usize| uid.is_none_or(|u| self.rows[i].uid == Ok(u));
        if !root.reliable() || !allowed(i) {
            return None;
        }
        let parents = self.parents.get_or_init(|| self.parent_indices());
        // The verified links form a forest. Thread siblings by index to avoid
        // one allocation per parent, and use an explicit stack for deep trees.
        let mut links = vec![(usize::MAX, usize::MAX); parents.len()];
        for (j, parent) in parents.iter().enumerate() {
            if let Some(parent) = *parent
                && allowed(j)
            {
                links[j].1 = links[parent].0;
                links[parent].0 = j;
            }
        }
        let mut pending = vec![i];
        Some(ResourceTotals::sum(std::iter::from_fn(|| {
            let j = pending.pop()?;
            let mut child = links[j].0;
            while child != usize::MAX {
                pending.push(child);
                child = links[child].1;
            }
            Some(&self.rows[j])
        })))
    }
}
