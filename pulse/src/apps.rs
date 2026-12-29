//! A projection of the filtered process list. Headers never carry an actionable key.
use super::*;
use std::collections::{HashMap, HashSet};
type Id = (u32, u64);

pub struct Group {
    id: Id,
    pub total: Process,
    pub count: usize,
    partial: u32,
    expanded: bool,
}

impl Group {
    pub fn partial(&self, col: Column) -> bool {
        self.partial & (1 << col as u32) != 0
    }

    fn new(id: Id, name: &str, members: &[&Process], expanded: bool) -> Self {
        let totals = AppTotals::new(name, members);
        let total = totals.process;
        let partial = totals.readable.iter().enumerate().fold(0, |bits, (i, &n)| {
            if n < members.len() {
                bits | (1 << i)
            } else {
                bits
            }
        });
        Self {
            id,
            total,
            count: members.len(),
            partial,
            expanded,
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    Header(usize),
    Member(ProcessKey, Option<usize>),
}

#[derive(Default)]
pub struct Apps {
    rows: Vec<Row>,
    groups: Vec<Group>,
    visible: Vec<ProcessKey>,
    expanded: HashSet<Id>,
    search_closed: HashSet<Id>,
    searching: bool,
    cursor: Option<Id>,
    pub dirty: bool,
}

impl Apps {
    pub fn visible<'a>(&'a self, view: &'a View) -> &'a [ProcessKey] {
        if self.rows.is_empty() {
            &view.keys
        } else {
            &self.visible
        }
    }
    pub fn len(&self, view: &View) -> usize {
        if self.rows.is_empty() {
            view.keys.len()
        } else {
            self.rows.len()
        }
    }
    pub fn key(&self, view: &View, i: usize) -> Option<ProcessKey> {
        match self.rows.get(i) {
            Some(Row::Header(_)) => None,
            Some(Row::Member(key, _)) => Some(*key),
            None => view.keys.get(i).copied().filter(|_| self.rows.is_empty()),
        }
    }
    pub fn header(&self, i: usize) -> Option<&Group> {
        match self.rows.get(i)? {
            Row::Header(j) => self.groups.get(*j),
            _ => None,
        }
    }
    pub fn branch(&self, view: &View, i: usize) -> Option<TreeRow> {
        let (depth, expanded) = match self.rows.get(i) {
            Some(Row::Header(j)) => (0, Some(self.groups[*j].expanded)),
            Some(Row::Member(_, parent)) => (usize::from(parent.is_some()), None),
            None => return view.tree_row(i),
        };
        Some(TreeRow {
            depth,
            expanded,
            context: false,
        })
    }
    pub fn selection(&self, view: &View) -> Option<usize> {
        if let Some(key) = view.selected {
            return (0..self.len(view)).find(|&i| self.key(view, i) == Some(key));
        }
        let id = self.cursor?;
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Header(j) if self.groups[*j].id == id))
    }
    pub fn select(&mut self, i: Option<usize>) {
        self.cursor = i.and_then(|i| self.header(i)).map(|g| g.id);
    }
    pub fn toggle(&mut self, i: usize) {
        let Some(g) = self.header(i) else { return };
        let id = g.id;
        let expand = !g.expanded;
        self.cursor = Some(id);
        let saved = if self.searching {
            &mut self.search_closed
        } else {
            &mut self.expanded
        };
        if expand != self.searching {
            saved.insert(id);
        } else {
            saved.remove(&id);
        }
        self.dirty = true;
    }
    pub fn reset_search(&mut self) {
        self.search_closed.clear();
        self.dirty = true;
    }

    pub fn rebuild(
        &mut self,
        s: &Snapshot,
        view: &mut View,
        index: &index::Index,
        layout: &prefs::Layout,
        searching: bool,
    ) {
        self.dirty = false;
        self.searching = searching;
        self.rows.clear();
        self.groups.clear();
        self.visible.clear();
        let id = |p: &Process| Some((p.uid.ok()?, index.app(p)?.id));
        let mut all: HashMap<Id, Vec<&Process>> = HashMap::new();
        for p in &s.rows {
            if let Some(id) = id(p) {
                all.entry(id).or_default().push(p);
            }
        }
        self.expanded.retain(|k| all.contains_key(k));
        self.search_closed.retain(|k| all.contains_key(k));
        let mut matching: HashMap<Id, Vec<ProcessKey>> = HashMap::new();
        let mut roots = Vec::new();
        for &key in &view.keys {
            let Some(p) = s.get(key) else { continue };
            let Some(id) = id(p).filter(|id| all[id].len() > 1) else {
                roots.push(Row::Member(key, None));
                continue;
            };
            matching.entry(id).or_default().push(key);
        }
        for (&id, keys) in &matching {
            let members = &all[&id];
            let name = index.app(members[0]).unwrap().name.as_str();
            let expanded = if searching {
                !self.search_closed.contains(&id)
            } else {
                self.expanded.contains(&id)
            };
            let expanded = expanded || view.selected.is_some_and(|k| keys.contains(&k));
            roots.push(Row::Header(self.groups.len()));
            self.groups.push(Group::new(id, name, members, expanded));
        }
        let process = |row: &Row| match *row {
            Row::Member(key, _) => s.get(key).unwrap(),
            Row::Header(j) => &self.groups[j].total,
        };
        let sort = layout.sort;
        roots.sort_unstable_by(|a, b| {
            let (p, q) = (process(a), process(b));
            // Instance-only columns have no meaningful value on a header.
            let instance = matches!(sort, Column::Pid | Column::Parent | Column::Start);
            let order = if instance && matches!((a, b), (Row::Header(_), _) | (_, Row::Header(_))) {
                matches!(a, Row::Header(_)).cmp(&matches!(b, Row::Header(_)))
            } else {
                sort.cmp(p, q, layout.desc)
            };
            order.then_with(|| p.key.pid.cmp(&q.key.pid))
        });
        for root in roots {
            self.rows.push(root);
            match root {
                Row::Member(k, _) => self.visible.push(k),
                Row::Header(j) => {
                    let group = &self.groups[j];
                    if group.expanded {
                        for &key in &matching[&group.id] {
                            self.rows.push(Row::Member(key, Some(j)));
                            self.visible.push(key);
                        }
                    }
                }
            }
        }
        if self
            .cursor
            .is_some_and(|id| !self.groups.iter().any(|g| g.id == id))
        {
            self.cursor = None;
        }
        view.first_match = self.visible.first().copied();
    }
}
