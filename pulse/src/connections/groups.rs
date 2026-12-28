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

#[derive(Default)]
struct Totals {
    // None means all members agree, including all peers absent.
    distinct: [Option<usize>; 5],
    listen: usize,
    connected: usize,
    udp: usize,
    mixed_state: bool,
    mixed_family: bool,
}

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
        let first = &sockets[self.first()];
        let all = || self.members.iter().map(|&i| &sockets[i]);
        macro_rules! distinct {
            ($field:expr) => {{
                let value = ($field)(first);
                all()
                    .any(|r| ($field)(r) != value)
                    .then(|| all().filter_map($field).collect::<HashSet<_>>().len())
            }};
        }
        self.totals.distinct = [
            distinct!(|s: &Socket| Some(s.key.pid)),
            distinct!(|s: &Socket| Some(s.local)),
            distinct!(|s: &Socket| Some(s.port)),
            distinct!(|s: &Socket| s.peer.map(|p| p.0)),
            distinct!(|s: &Socket| s.peer.map(|p| p.1)),
        ];
        for r in all() {
            let t = &mut self.totals;
            t.mixed_state |= r.tcp != first.tcp;
            t.mixed_family |= r.local.is_ipv4() != first.local.is_ipv4();
            match r.tcp {
                Some(1) => t.listen += 1,
                Some(4) => t.connected += 1,
                None => t.udp += 1,
                _ => {}
            }
        }
    }

    pub fn summary(&self, row: &mut cpui::TableRow<'_, '_>, first: &Socket) {
        let t = &self.totals;
        let [pids, local, ports, remote, peers] = t.distinct;
        macro_rules! cell {
            ($count:expr, $value:expr, $unit:literal) => {
                if let Some(count) = $count {
                    row.text(format!("{} {}", count, $unit)).muted().truncate();
                } else {
                    let label = $value.map_or_else(|| "—".to_string(), |v| v.to_string());
                    row.text(&label)
                        .tabular_nums(true)
                        .truncate()
                        .tooltip(&label);
                }
            };
        }
        cell!(pids, Some(first.key.pid), "进程");
        let protocol = if t.udp != 0 && t.udp != self.len() {
            "混合"
        } else if t.mixed_family {
            if first.tcp.is_some() { "TCP" } else { "UDP" }
        } else {
            protocol(first)
        };
        row.text(protocol).muted();
        cell!(local, Some(first.local), "个地址");
        cell!(ports, Some(first.port), "个");
        cell!(remote, first.peer.map(|p| p.0), "个地址");
        cell!(peers, first.peer.map(|p| p.1), "个");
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
        self.index.app(p).map(|(_, name)| name)
    }

    fn id(&self, p: &Process) -> Id {
        if self.mode == Grouping::App
            && let Ok(uid) = p.uid
            && let Some((id, _)) = self.index.app(p)
        {
            Id::App(uid, id)
        } else {
            Id::Process(p.key)
        }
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
