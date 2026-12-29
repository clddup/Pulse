//! Project already filtered, sorted socket indices. A header is never a socket target.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Id {
    Process(ProcessKey),
    App(u32, u64),
}

#[derive(Clone, Copy)]
enum Line {
    Header(usize),
    Socket(usize, bool),
}

pub(super) struct Group {
    id: Id,
    members: Vec<usize>,
    totals: Totals,
    pub expanded: bool,
}

use pulse_core::connections::Totals;

impl Group {
    pub fn first(&self) -> usize {
        self.members[0]
    }
    pub fn len(&self) -> usize {
        self.members.len()
    }

    // Compute cardinalities only on a new projection, not on scroll or hover.
    // Omit absent peers from distinct counts, not from the equality check.
    fn summarize(&mut self, sockets: &[Socket]) {
        self.totals = Totals::summarize(self.members.iter().map(|&i| &sockets[i]));
    }

    pub fn summary(
        &self,
        row: &mut cpui::TableRow<'_, '_>,
        first: &Socket,
        labels: &mut table::Labels,
    ) {
        let t = &self.totals;
        let [pids, local, ports, remote, peers] = t.distinct;
        use table::Value::{Address, Integer};
        let mut cell = |row: &mut cpui::TableRow<'_, '_>,
                        count: Option<usize>,
                        value: Option<table::Value>,
                        unit: &str| {
            if let Some(n) = count {
                row.text(format_args!("{n} {unit}")).muted().truncate();
            } else {
                let text = value.map_or("—", |v| labels.text(v));
                row.text(text).tabular_nums(true).truncate().tooltip(text);
            }
        };
        cell(row, pids, Some(Integer(first.key.pid.into())), "进程");
        let protocol = if t.udp != 0 && t.udp != self.len() {
            "混合"
        } else if t.mixed_family {
            if first.tcp.is_some() { "TCP" } else { "UDP" }
        } else {
            protocol(first)
        };
        row.text(protocol).muted();
        cell(row, local, Some(Address(first.local)), "个地址");
        cell(row, ports, Some(Integer(first.port.into())), "个");
        cell(row, remote, first.peer.map(|p| Address(p.0)), "个地址");
        cell(row, peers, first.peer.map(|p| Integer(p.1.into())), "个");
        if t.mixed_state {
            let other = self.len() - t.connected - t.listen - t.udp;
            let text = if t.connected > 0 {
                format!("{} 已连接", t.connected)
            } else {
                "多种状态".into()
            };
            row.text(text).truncate().tooltip(format!(
                "监听 {} · 已连接 {} · 其他 TCP {other} · UDP {}",
                t.listen, t.connected, t.udp
            ));
        } else {
            status_cell(row, first);
        }
    }
}

#[derive(Default)]
pub(super) struct Groups {
    pub mode: Grouping,
    pub index: index::Index,
    lines: Vec<Line>,
    groups: Vec<Group>,
    expanded: HashSet<Id>,
    search_closed: HashSet<Id>,
    searching: bool,
    cursor: Option<Id>,
}

impl Groups {
    pub fn app<'a>(&'a self, p: &Process) -> Option<&'a str> {
        self.index.app(p).map(|app| app.name.as_str())
    }

    fn id(&self, p: &Process) -> Id {
        if self.mode == Grouping::App
            && let Ok(uid) = p.uid
            && let Some(app) = self.index.app(p)
        {
            Id::App(uid, app.id)
        } else {
            Id::Process(p.key)
        }
    }

    pub fn display_app(&self, p: &Process, child: bool) -> Option<&index::IndexedApp> {
        if child || self.mode != Grouping::App {
            return None;
        }
        self.index.app(p)
    }

    pub fn rebuild(
        &mut self,
        data: &Sample,
        rows: &[usize],
        searching: bool,
        selected: Option<Socket>,
    ) {
        if self.mode == Grouping::Flat {
            return;
        }
        self.searching = searching;
        self.lines.clear();
        self.groups.clear();
        let sockets = &data.report.rows;
        // First occurrence determines group order; member order and pins
        // follow the same sort as the ungrouped table.
        let mut positions = HashMap::new();
        for &i in rows {
            let r = &sockets[i];
            let id = self.id(data.snapshot.get(r.key).unwrap());
            let j = *positions.entry(id).or_insert_with(|| {
                self.groups.push(Group {
                    id,
                    members: Vec::new(),
                    totals: Totals::default(),
                    expanded: if searching {
                        !self.search_closed.contains(&id)
                    } else {
                        self.expanded.contains(&id)
                    },
                });
                self.groups.len() - 1
            });
            let group = &mut self.groups[j];
            group.members.push(i);
            group.expanded |= selected.as_ref() == Some(r);
        }
        if searching {
            self.search_closed.retain(|id| positions.contains_key(id));
        } else {
            self.expanded.retain(|id| positions.contains_key(id));
        }
        for (j, g) in self.groups.iter_mut().enumerate() {
            if g.len() == 1 {
                self.lines.push(Line::Socket(g.first(), false));
            } else {
                g.summarize(sockets);
                self.lines.push(Line::Header(j));
                if g.expanded {
                    self.lines
                        .extend(g.members.iter().map(|&i| Line::Socket(i, true)));
                }
            }
        }
        if self.cursor.is_some_and(|id| {
            positions
                .get(&id)
                .is_none_or(|&j| self.groups[j].len() == 1)
        }) {
            self.cursor = None;
        }
    }

    pub fn count(&self) -> usize {
        self.groups.len()
    }
    pub fn reset_search(&mut self) {
        self.search_closed.clear();
    }
    pub fn len(&self, rows: &[usize]) -> usize {
        if self.mode == Grouping::Flat {
            rows.len()
        } else {
            self.lines.len()
        }
    }
    pub fn header(&self, i: usize) -> Option<&Group> {
        match self.lines.get(i)? {
            Line::Header(j) => self.groups.get(*j),
            _ => None,
        }
    }
    pub fn child(&self, i: usize) -> bool {
        matches!(self.lines.get(i), Some(Line::Socket(_, true)))
    }
    pub fn socket(&self, rows: &[usize], i: usize) -> Option<usize> {
        if self.mode == Grouping::Flat {
            return rows.get(i).copied();
        }
        match self.lines.get(i)? {
            Line::Socket(index, _) => Some(*index),
            Line::Header(_) => None,
        }
    }
    pub fn selection(
        &self,
        rows: &[usize],
        sockets: &[Socket],
        selected: Option<Socket>,
    ) -> Option<usize> {
        if let Some(r) = selected {
            return (0..self.len(rows))
                .find(|&i| self.socket(rows, i).is_some_and(|j| sockets[j] == r));
        }
        let id = self.cursor?;
        self.lines
            .iter()
            .position(|line| matches!(line, Line::Header(j) if self.groups[*j].id == id))
    }
    pub fn select(&mut self, i: Option<usize>) {
        self.cursor = i.and_then(|i| self.header(i)).map(|g| g.id);
    }
    pub fn toggle(&mut self, i: usize) {
        let Some(group) = self.header(i) else { return };
        let (id, expand) = (group.id, !group.expanded);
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
    }
}
