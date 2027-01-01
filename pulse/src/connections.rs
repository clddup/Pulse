//! The connections table is a socket projection, not a sixth per-process layout.
use super::*;
mod groups;
use prefs::ConnectionGrouping as Grouping;
use pulse_macos::connections::{Reader, Report, Socket};
use pulse_macos::toolbar::{ConnectionAction, ConnectionMenu};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

struct Sample {
    snapshot: Arc<Snapshot>,
    report: Report,
    wall: SystemTime,
}

struct Pending {
    cancel: Arc<AtomicBool>,
    rx: Receiver<Sample>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct Panel {
    pub query: String,
    pub selected: Option<Socket>,
    pub menu_target: Option<Socket>,
    pinned: Option<Socket>,
    pub owners: Vec<ProcessKey>,
    pending: Option<Pending>,
    last: Option<u64>,
    sample: Option<Sample>,
    failed: bool,
    rows: Vec<usize>,
    groups: groups::Groups,
    labels: table::Labels,
    counts: [usize; 3],
    sort: Sort,
    filter: (String, Option<u32>, bool),
    listeners: bool,
    dirty: bool,
    reset: bool,
    area: Option<cpui::Response>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            query: String::new(),
            selected: None,
            menu_target: None,
            pinned: None,
            owners: vec![],
            pending: None,
            last: None,
            sample: None,
            failed: false,
            rows: vec![],
            groups: Default::default(),
            labels: Default::default(),
            counts: [0; 3],
            sort: Sort::descending(4),
            filter: Default::default(),
            listeners: false,
            dirty: false,
            reset: true,
            area: None,
        }
    }
}

pub(super) fn endpoints(r: Socket) -> String {
    use std::net::SocketAddr;
    let local = SocketAddr::new(r.local, r.port);
    match r.peer {
        Some((ip, port)) => format!("{local} → {}", SocketAddr::new(ip, port)),
        None => local.to_string(),
    }
}

fn protocol(r: &Socket) -> &'static str {
    match (r.tcp.is_some(), r.local.is_ipv6()) {
        (true, false) => "TCP",
        (true, true) => "TCP v6",
        (false, false) => "UDP",
        (false, true) => "UDP v6",
    }
}

fn state(r: &Socket) -> &'static str {
    match r.tcp {
        None => "—",
        Some(0) => "已关闭",
        Some(1) => "监听",
        Some(2) => "连接中",
        Some(3) => "握手中",
        Some(4) => "已连接",
        Some(5) => "等待关闭",
        Some(6 | 9) => "等待结束",
        Some(7) => "关闭中",
        Some(8) => "等待确认",
        Some(10) => "等待超时",
        _ => "未知",
    }
}

fn status_cell(row: &mut cpui::TableRow<'_, '_>, r: &Socket) {
    row.cell(|ui| {
        ui.row().fill().items_center().gap(5).children(|ui| {
            let theme = ui.theme();
            let color = match r.tcp {
                Some(1) => theme.accent,
                Some(4) => cpui::Color::hex(if theme.is_dark() { 0x41ce82 } else { 0x149854 }),
                _ => theme.muted_foreground,
            };
            ui.text("●").text_size(10).text_color(color);
            ui.text(state(r)).truncate();
        });
    });
}

fn matches(r: &Socket, name: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if let Ok(n) = query.parse::<i32>() {
        return r.key.pid == n
            || i32::from(r.port) == n
            || r.peer.is_some_and(|(_, p)| i32::from(p) == n);
    }
    name.to_lowercase().contains(query)
        || protocol(r).to_ascii_lowercase().contains(query)
        || state(r).contains(query)
        || r.local.to_string().contains(query)
        || r.peer.is_some_and(|(ip, _)| ip.to_string().contains(query))
}

impl Panel {
    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.groups.select(None);
    }

    fn set_grouping(&mut self, mode: Grouping) {
        if self.groups.mode != mode {
            self.groups = Default::default();
            self.groups.mode = mode;
            self.menu_target = None;
            self.reset = true;
            self.dirty = true;
        }
    }

    pub(super) fn live_owner(&self, key: ProcessKey, deadline: Duration) -> bool {
        !self.failed
            && self.selected.is_some_and(|s| s.key == key)
            && self.owners.contains(&key)
            && self
                .sample
                .as_ref()
                .is_some_and(|s| s.snapshot.end.elapsed() < deadline)
    }

    pub fn toggle_listeners(&mut self) {
        self.listeners = !self.listeners;
    }
    pub fn listeners(&self) -> bool {
        self.listeners
    }

    // One bounded job at a time, driven by foreground process samples.
    // Pointer/animation frames never start extra enumerations.
    fn poll(&mut self, ui: &Ui, snapshot: &Arc<Snapshot>, active: bool) {
        if let Some(job) = &self.pending {
            match job.rx.try_recv() {
                Ok(sample) => {
                    self.sample = Some(sample);
                    self.failed = false;
                    self.dirty = true;
                }
                Err(TryRecvError::Disconnected) => self.failed = true,
                Err(TryRecvError::Empty) => return,
            }
            self.pending = None;
        }
        if !active || self.last == Some(snapshot.generation) {
            return;
        }
        self.last = Some(snapshot.generation);
        let snapshot = snapshot.clone();
        let waker = ui.waker();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let job = std::thread::Builder::new()
            .name("pulse-connections".into())
            .spawn(move || {
                let report = Reader::default().read(snapshot.rows.iter().map(|p| p.key), &stop);
                if !stop.load(Ordering::Relaxed)
                    && tx
                        .send(Sample {
                            snapshot,
                            report,
                            wall: SystemTime::now(),
                        })
                        .is_ok()
                {
                    waker.wake();
                }
            });
        if job.is_ok() {
            self.pending = Some(Pending { cancel, rx });
        } else {
            self.failed = true;
        }
    }

    fn refresh(&mut self, uid: Option<u32>) {
        if self.filter.0 != self.query || self.filter.1 != uid || self.filter.2 != self.listeners {
            self.groups.reset_search();
            self.filter = (self.query.clone(), uid, self.listeners);
            self.reset = true;
            self.dirty = true;
        }
        let Some(data) = &self.sample else { return };
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let rows = &data.report.rows;
        let process = |r: &Socket| data.snapshot.get(r.key).unwrap();
        let name = |r: &Socket| process(r).name.as_deref().unwrap_or("—");
        let query = self.query.trim().to_lowercase();
        let search_app = self.groups.mode == Grouping::App && query.parse::<i32>().is_err();
        self.rows.clear();
        self.owners.clear();
        self.counts = [0; 3];
        for (i, r) in rows.iter().enumerate() {
            if (self.listeners && r.tcp != Some(1))
                || uid.is_some_and(|u| process(r).uid != Ok(u))
                || !(matches(r, name(r), &query)
                    || (search_app
                        && self
                            .groups
                            .app(process(r))
                            .is_some_and(|app| app.to_lowercase().contains(&query))))
            {
                continue;
            }
            self.rows.push(i);
            if self.owners.last() != Some(&r.key) {
                self.owners.push(r.key);
            }
            match r.tcp {
                Some(1) => self.counts[0] += 1,
                Some(4) => self.counts[1] += 1,
                None => self.counts[2] += 1,
                _ => {}
            }
        }
        self.rows.sort_unstable_by(|&i, &j| {
            let (a, b) = (&rows[i], &rows[j]);
            let order = match self.sort.column {
                0 => self
                    .groups
                    .app(process(a))
                    .unwrap_or_else(|| name(a))
                    .cmp(self.groups.app(process(b)).unwrap_or_else(|| name(b))),
                1 => a.key.pid.cmp(&b.key.pid),
                2 => protocol(a).cmp(protocol(b)),
                3 => a.local.cmp(&b.local),
                4 => a.port.cmp(&b.port),
                5 => a.peer.map(|p| p.0).cmp(&b.peer.map(|p| p.0)),
                6 => a.peer.map(|p| p.1).cmp(&b.peer.map(|p| p.1)),
                _ => a.tcp.cmp(&b.tcp),
            };
            let order = if self.sort.direction == SortDirection::Descending {
                order.reverse()
            } else {
                order
            };
            order.then_with(|| (a.key.pid, a.fd).cmp(&(b.key.pid, b.fd)))
        });
        // Filtering can hide a pin. A closed socket or reused descriptor must clear it.
        if let Some(pin) = self.pinned {
            if let Some(i) = self.rows.iter().position(|&i| rows[i] == pin) {
                self.rows[..=i].rotate_right(1);
            } else if !rows.contains(&pin) {
                self.pinned = None;
            }
        }
        self.selected = self
            .selected
            .filter(|s| self.rows.iter().any(|&i| rows[i] == *s));
        self.groups
            .rebuild(data, &self.rows, !query.is_empty(), self.selected);
    }

    fn table(&mut self, ui: &mut Ui, icons: &mut style::Icons, focus: bool) -> bool {
        let Some(data) = &self.sample else {
            return false;
        };
        let sockets = &data.report.rows;
        let groups = &self.groups;
        let get = |i: usize| groups.socket(&self.rows, i).map(|j| sockets[j]);
        let address = (ui.window_size().0 * 0.22 - 76.).clamp(113., 290.);
        let narrow = groups.mode != Grouping::Flat && ui.window_size().0 < 980.;
        let port = if narrow { 80 } else { 86 };
        let columns = [
            TableColumn::new(match groups.mode {
                Grouping::Flat => "进程",
                Grouping::Process => "进程（连接数）",
                Grouping::App => "应用（连接数）",
            })
            .w_fill(),
            TableColumn::new("PID")
                .w(if narrow { 62 } else { 66 })
                .align(Align::End),
            TableColumn::new("协议").w(if narrow { 64 } else { 70 }),
            TableColumn::new("本地地址").w(address),
            TableColumn::new("本地端口").w(port).align(Align::End),
            TableColumn::new("远程地址").w(address),
            TableColumn::new("远程端口").w(port).align(Align::End),
            TableColumn::new("状态").w(if narrow { 84 } else { 94 }),
        ]
        .map(|c| c.sortable());
        let mut sort = Some(self.sort);
        let current = groups.selection(&self.rows, sockets, self.selected);
        let mut cursor = if ui.input().secondary {
            None
        } else if focus {
            Some(0)
        } else {
            current
        };
        let mut toggle = None;
        if groups.mode != Grouping::Flat
            && self.area.as_ref().is_some_and(|a| a.focused())
            && let Some(i) = cursor
        {
            if ui.take_key(Key::Left) {
                if groups.header(i).is_some_and(|g| g.expanded) {
                    toggle = Some(i);
                } else if groups.child(i) {
                    cursor = (0..i).rev().find(|&j| groups.header(j).is_some());
                }
            } else if let Some(g) = groups.header(i)
                && ui.take_key(Key::Right)
            {
                if g.expanded {
                    cursor = Some(i + 1);
                } else {
                    toggle = Some(i);
                }
            }
        }
        let theme = ui.theme();
        self.labels.begin();
        let result = ui
            .table(&columns, groups.len(&self.rows))
            .h_fill()
            .row_height(style::ROW)
            .selected(&mut cursor)
            .sort(&mut sort)
            .show(|row, i| {
                let header = groups.header(i);
                let r = header.map_or_else(|| get(i).unwrap(), |g| sockets[g.first()]);
                let p = data.snapshot.get(r.key).unwrap();
                let hovered = row.response().hovered();
                row.cell(|ui| {
                    let child = groups.child(i);
                    let indent = if child {
                        36
                    } else if groups.mode != Grouping::Flat && header.is_none() {
                        20
                    } else {
                        0
                    };
                    ui.row()
                        .fill()
                        .items_center()
                        .pl(indent)
                        .gap(6)
                        .children(|ui| {
                            if self.pinned == Some(r) && header.is_none_or(|g| !g.expanded) {
                                if let cpui::IconSource::Bitmap(pin) = style::symbol(
                                    ui,
                                    c"pin.fill",
                                    [55, 139, 235],
                                    IconName::ArrowUp,
                                    13.,
                                ) {
                                    ui.image(&pin).size(13, 13).tooltip("已置顶");
                                } else {
                                    ui.icon(IconName::ArrowUp)
                                        .size(13)
                                        .text_color(theme.accent)
                                        .tooltip("已置顶");
                                }
                            }
                            let app = groups.display_app(p, child);
                            let icon = app.and_then(index::IndexedApp::icon);
                            if let Some(g) = header {
                                ui.row().items_center().gap(0).children(|ui| {
                                    if style::disclosure(ui, g.expanded, ("展开连接", "收起连接"))
                                        .clicked()
                                    {
                                        toggle = Some(i);
                                    }
                                    icons.app_row(ui, p, icon);
                                });
                            } else {
                                icons.app_row(ui, p, icon);
                            }
                            let process = p.name.as_deref().unwrap_or("—");
                            let name = app.map_or(process, |a| a.name.as_str());
                            if let Some(g) = header {
                                style::list_name(
                                    ui,
                                    name,
                                    hovered,
                                    cpui::FontWeight::SEMIBOLD,
                                    false,
                                );
                                ui.text(format!("{} 条", g.len())).text_size(11).muted();
                            } else if name == process {
                                style::list_name(
                                    ui,
                                    name,
                                    hovered,
                                    cpui::FontWeight::NORMAL,
                                    false,
                                );
                            } else {
                                ui.text(name).w_fill().truncate().tooltip(process);
                            }
                        });
                });
                if let Some(g) = header {
                    g.summary(row, &r, &mut self.labels);
                    return;
                }
                row.text(r.key.pid).tabular_nums(true);
                row.text(protocol(&r)).muted();
                let addr = self.labels.text(table::Value::Address(r.local));
                row.text(addr).tabular_nums(true).truncate().tooltip(addr);
                row.text(r.port).tabular_nums(true);
                if let Some((ip, port)) = r.peer {
                    let addr = self.labels.text(table::Value::Address(ip));
                    row.text(addr).tabular_nums(true).truncate().tooltip(addr);
                    row.text(port).tabular_nums(true);
                } else {
                    row.text("—").muted();
                    row.text("—").muted();
                }
                status_cell(row, &r);
            });
        self.area = Some(result.response());
        if focus {
            ui.focus(&result.response());
            ui.scroll_to_row(&result.response(), 0);
        } else if self.reset {
            ui.set_scroll_offset(&result.response(), 0);
        }
        self.reset = false;
        if result.sort_changed() {
            self.sort = sort.unwrap_or_else(|| Sort::ascending(self.sort.column));
            self.dirty = true;
            self.reset = true;
            ui.request_repaint();
        }
        if let Some(i) =
            toggle.or_else(|| result.activated().filter(|&i| groups.header(i).is_some()))
        {
            ui.focus(&result.response());
            self.groups.toggle(i);
            self.selected = None;
            self.menu_target = None;
            self.dirty = true;
            ui.request_repaint();
            return false;
        }
        let next = result.activated().or(cursor);
        self.selected = next.and_then(get);
        self.groups.select(next);
        if result.response().secondary_clicked() {
            self.menu_target = self.selected;
        }
        result.activated().is_some() && self.selected.is_some()
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        icons: &mut style::Icons,
        focus: bool,
        paused: bool,
        stale: bool,
        status: Option<&str>,
    ) -> bool {
        let theme = ui.theme();
        let mut open = false;
        ui.stack().fill().bg(theme.surface).children(|ui| {
            let offset = self.area.as_ref().map_or(0., |r| ui.scroll_offset(r));
            icons.begin(ui, offset, &self.query);
            if self.rows.is_empty() {
                self.area = None;
                let message = if self.failed || stale {
                    "无法更新连接"
                } else if self.sample.is_none() {
                    if paused {
                        "已暂停，继续刷新后读取连接"
                    } else {
                        "正在读取连接…"
                    }
                } else if self
                    .sample
                    .as_ref()
                    .is_some_and(|s| s.report.rows.is_empty())
                {
                    "没有可读取的连接"
                } else if self.groups.index.busy() {
                    "正在识别应用…"
                } else {
                    "没有匹配的连接"
                };
                ui.column()
                    .fill()
                    .items_center()
                    .justify_center()
                    .children(|ui| {
                        ui.text(message).muted();
                        if (!self.query.is_empty() || self.listeners)
                            && ui.button("清除筛选").small().outline().clicked()
                        {
                            self.query.clear();
                            self.listeners = false;
                            ui.request_repaint();
                        }
                    });
            } else {
                style::stripes(ui, offset);
                ui.column().fill().px(style::LIST_INSET).children(|ui| {
                    open = ui.with_theme(style::table(theme), |ui| self.table(ui, icons, focus));
                });
            }
        });
        ui.separator();
        ui.row()
            .w_fill()
            .h(STATUS_HEIGHT)
            .px(style::CONTENT_INSET)
            .gap(10)
            .text_size(11)
            .tabular_nums(true)
            .children(|ui| {
                if let Some(s) = &self.sample {
                    if self.groups.mode != Grouping::Flat {
                        ui.text(format!("{} 组", self.groups.count()));
                    }
                    let [listen, connected, udp] = self.counts;
                    ui.text(format!(
                        "{} 条  ·  监听 {listen}  ·  已连接 {connected}  ·  UDP {udp}",
                        self.rows.len()
                    ));
                    if s.report.limited {
                        ui.text("已达采集上限").text_color(theme.danger);
                    }
                    if s.report.unreadable > 0 || s.report.skipped_fds > 0 {
                        ui.text("部分可读").muted().tooltip(format!(
                            "{} 个进程无法读取或身份变化，{} 个套接字不可读或已关闭",
                            s.report.unreadable, s.report.skipped_fds
                        ));
                    }
                    if self.groups.index.busy() {
                        ui.text("正在识别应用…").muted();
                    } else if self.groups.index.failed {
                        ui.text("部分应用未识别").muted();
                    }
                    ui.spacer();
                    let hint = if self.groups.mode == Grouping::Flat {
                        "双击查看进程详情"
                    } else {
                        "双击展开分组或查看进程详情"
                    };
                    ui.text(status.unwrap_or(hint)).muted().truncate();
                    ui.text(format!("更新于 {}", clock(s.wall))).muted();
                } else {
                    ui.spacer();
                }
                if paused {
                    ui.text("已暂停");
                } else if self.failed || stale {
                    ui.text("更新失败").text_color(theme.danger);
                }
            });
        open
    }
}

impl Pulse {
    pub(super) fn show_connections(&mut self) {
        if self.connections.is_some() {
            return;
        }
        self.connections = Some(Box::default());
        #[cfg(any(test, feature = "lifecycle-test"))]
        if self.icons.sample.is_some()
            && let Some(snapshot) = &self.snapshot
            && snapshot.rows.len() >= 11
        {
            self.connections.as_mut().unwrap().preview(snapshot.clone());
        }
        self.network.store(false, Ordering::Relaxed);
        self.row_target = None;
        self.frozen_rows = None;
        self.index.clear();
        self.view.set_command_hits(None);
        self.area = None;
    }

    // AppKit returns a command, never a row number. Copy from the clicked
    // snapshot, but check the current process identity for navigation or exit.
    pub(super) fn connection_action(&mut self, action: ConnectionAction) -> Option<String> {
        use ConnectionAction::*;
        let panel = self.connections.as_mut()?;
        let r = panel.menu_target.take()?;
        match action {
            Endpoints => return Some(endpoints(r)),
            LocalIp => return Some(r.local.to_string()),
            LocalPort => return Some(r.port.to_string()),
            RemoteIp => return Some(r.peer?.0.to_string()),
            RemotePort => return Some(r.peer?.1.to_string()),
            Pid => return Some(r.key.pid.to_string()),
            Name => {
                return panel
                    .sample
                    .as_ref()?
                    .snapshot
                    .get(r.key)?
                    .name
                    .as_deref()
                    .ok()
                    .map(str::to_owned);
            }
            Pin => {
                panel.pinned = (panel.pinned != Some(r)).then_some(r);
                panel.dirty = true;
                panel.reset = true;
            }
            Reveal | Stop => {
                if panel.selected != Some(r) || !r.key.reliable() {
                    return None;
                }
                let p = self.snapshot.as_ref()?.get(r.key)?;
                if self.mine && p.uid != Ok(self.uid) {
                    return None;
                }
                if action == Stop {
                    self.ask_exit(r.key, false);
                } else {
                    self.switch_page(self.prefs.page);
                    self.clear_search();
                    self.view.reveal(r.key);
                    self.apps.select(None);
                }
            }
        }
        None
    }

    fn connection_menu(&mut self, ui: &mut Ui) {
        let Some(panel) = self.connections.as_deref() else {
            return;
        };
        let Some(r) = panel.menu_target else { return };
        let live = r.key.reliable() && self.active_key() == Some(r.key);
        let pinned = panel.pinned == Some(r);
        if let Some(bar) = &self.native {
            if !ui.input().secondary {
                return;
            }
            let (w, h) = ui.window_size();
            let menu = ConnectionMenu {
                pid: r.key.pid,
                live,
                can_stop: self.can_stop(r.key),
                peer: r.peer.is_some(),
                pinned,
            };
            if let Some((x, y)) = ui.pointer()
                && w > 0.
                && h > 0.
                && bar.connection_menu(x / w, y / h, menu)
            {
                ui.request_repaint();
                return;
            }
        } else if let Some(area) = &panel.area {
            // The offscreen preview has no AppKit menu or exit confirmation sheet.
            use ConnectionAction::*;
            let mut action = None;
            self.menu = ui
                .context_menu(area)
                .children(|ui| {
                    if ui.menu_item("转到进程").disabled(!live).clicked() {
                        action = Some(Reveal);
                    }
                    if ui
                        .menu_item(if pinned { "取消置顶" } else { "置顶" })
                        .clicked()
                    {
                        action = Some(Pin);
                    }
                    ui.submenu("复制").children(|ui| {
                        for (label, item) in [
                            ("地址和端口", Endpoints),
                            ("本地地址", LocalIp),
                            ("本地端口", LocalPort),
                            ("远程地址", RemoteIp),
                            ("远程端口", RemotePort),
                            ("进程名称", Name),
                            ("PID", Pid),
                        ] {
                            let unavailable =
                                r.peer.is_none() && matches!(item, RemoteIp | RemotePort);
                            if ui.menu_item(label).disabled(unavailable).clicked() {
                                action = Some(item);
                            }
                        }
                    });
                })
                .is_some();
            if let Some(action) = action {
                if let Some(text) = self.connection_action(action) {
                    ui.copy_text(text);
                }
                ui.request_repaint();
                return;
            }
            if self.menu {
                return;
            }
        }
        self.connections.as_mut().unwrap().menu_target = None;
    }

    pub(super) fn connections_ui(&mut self, ui: &mut Ui, focus: bool, open: bool) {
        let mut stale = self.error.is_some();
        if self.monitor.is_some()
            && !self.paused
            && !stale
            && let Some(s) = &self.snapshot
        {
            let left = (2 * self.period()).saturating_sub(s.end.elapsed());
            stale = left.is_zero();
            if !stale {
                ui.request_repaint_after(left);
            }
        }
        let panel = self.connections.as_mut().unwrap();
        panel.set_grouping(self.prefs.connection_grouping);
        // Freeze both socket and bundle results through the release frame:
        // a pending app association can turn a real row into a header.
        let steady = !ui.input().down
            && !ui.input().pressed
            && !ui.input().released
            && !ui.input().secondary
            && panel.menu_target.is_none();
        if ui.input().released {
            ui.request_repaint();
        }
        if self.paused {
            panel.pending = None;
            panel.last = None;
        } else if steady
            && let Some(s) = &self.snapshot
            && !s.rows.is_empty()
        {
            panel.poll(ui, s, self.monitor.is_some() && !stale);
        }
        if steady
            && panel.groups.mode == Grouping::App
            && self.monitor.is_some()
            && let Some(data) = &panel.sample
        {
            panel.dirty |= panel
                .groups
                .index
                .refresh_owners(ui, &data.snapshot, &data.report.rows);
        }
        panel.refresh(self.mine.then_some(self.uid));
        let status = self.exits.status(ui);
        let activated = panel.draw(ui, &mut self.icons, focus, self.paused, stale, status);
        if (open || activated)
            && let Some(socket) = panel.selected
            && let Some(s) = self.snapshot.as_deref()
            && let Some(p) = s.get(socket.key)
        {
            let d = self
                .details
                .get_or_insert_with(|| detail::Details::new(ui.waker()));
            d.open(ui, p, s.parent(p).map(|q| q.key));
        }
        self.connection_menu(ui);
    }
}

#[cfg(any(test, feature = "lifecycle-test"))]
impl Panel {
    fn preview(&mut self, snapshot: Arc<Snapshot>) {
        let socket = |i: usize, fd, local: &str, port, peer: Option<(&str, u16)>, tcp| Socket {
            key: snapshot.rows[i].key,
            generation: fd as u64,
            fd,
            local: local.parse().unwrap(),
            port,
            peer: peer.map(|(ip, p)| (ip.parse().unwrap(), p)),
            tcp,
        };
        let rows = vec![
            socket(0, 9, "127.0.0.1", 8080, None, Some(1)),
            socket(
                0,
                10,
                "127.0.0.1",
                8080,
                Some(("127.0.0.1", 53102)),
                Some(4),
            ),
            socket(1, 4, "::1", 5173, None, Some(1)),
            socket(2, 7, "0.0.0.0", 5353, None, None),
            socket(
                4,
                5,
                "192.0.2.10",
                58132,
                Some(("203.0.113.4", 443)),
                Some(4),
            ),
            socket(
                4,
                8,
                "2001:db8::1234",
                58131,
                Some(("2001:db8:1234:5678:abcd:1234:5678:1", 443)),
                Some(4),
            ),
            socket(4, 9, "127.0.0.1", 53102, Some(("127.0.0.1", 8080)), Some(4)),
            socket(
                5,
                5,
                "192.0.2.10",
                53101,
                Some(("203.0.113.22", 22)),
                Some(4),
            ),
            socket(8, 5, "::", 9229, None, Some(1)),
            socket(
                10,
                5,
                "192.0.2.10",
                50123,
                Some(("198.51.100.3", 993)),
                Some(4),
            ),
        ];
        self.sample = Some(Sample {
            wall: snapshot.wall,
            snapshot,
            report: Report {
                rows,
                unreadable: 2,
                ..Default::default()
            },
        });
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_grouping_keeps_same_name_pids_and_reused_pids_separate() {
        let mut app = fixture::fixture();
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.set_grouping(Grouping::Process);
        panel.sort = Sort::ascending(1);
        panel.refresh(None);
        let len = |p: &Panel| p.groups.len(&p.rows);
        assert_eq!(len(panel), 7);
        assert_eq!(panel.counts, [3, 6, 1]);
        assert_eq!(panel.groups.header(0).unwrap().len(), 2);
        assert_eq!(panel.groups.socket(&panel.rows, 0), None);
        assert_eq!(panel.groups.socket(&panel.rows, 1), Some(2));
        panel.groups.toggle(0);
        panel.dirty = true;
        panel.refresh(None);
        assert_eq!(len(panel), 9);
        assert!(panel.groups.child(1));
        panel.query = "443".into();
        panel.refresh(None);
        assert_eq!(panel.rows.len(), 2);
        assert_eq!(len(panel), 3);
        assert!(panel.groups.header(0).unwrap().expanded);
        panel.query.clear();
        panel.refresh(None);
        assert!(panel.groups.header(0).unwrap().expanded);
        let data = panel.sample.as_mut().unwrap();
        let old = data.report.rows[0].key;
        let replacement = ProcessKey {
            start: Start::Mach(12345),
            ..old
        };
        app.snapshot = None;
        let s = Arc::get_mut(&mut data.snapshot).unwrap();
        let index = s.index.remove(&old).unwrap();
        s.rows[index].key = replacement;
        s.index.insert(replacement, index);
        for r in &mut data.report.rows[..2] {
            r.key = replacement;
        }
        panel.dirty = true;
        panel.refresh(None);
        assert!(!panel.groups.header(0).unwrap().expanded);
        assert_eq!(len(panel), 7);
    }

    #[test]
    fn app_icon_is_independent_of_the_first_socket_and_never_changes_its_owner() {
        let mut app = fixture::fixture();
        let snapshot = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        snapshot.rows[0].name = Ok("Example".into());
        snapshot.rows[1].name = Ok("Example Helper".into());
        snapshot.rows[1].ppid = Ok(1); // independent launchd service, not a child of main
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.set_grouping(Grouping::App);
        let data = panel.sample.as_mut().unwrap();
        let s = &data.snapshot;
        let [main, helper, other] = [&s.rows[0], &s.rows[1], &s.rows[2]];
        let groups = &mut panel.groups;
        for p in [main, helper, other] {
            groups.index.mock(p, 7, "Example", None);
        }
        for rows in [[2, 0], [0, 2]] {
            groups.rebuild(data, &rows, true, None);
            let first = groups.header(0).unwrap().first();
            assert_eq!(first, rows[0]);
            let p = s.get(data.report.rows[first].key).unwrap();
            assert_eq!(groups.display_app(p, false).unwrap().id, 7);
            assert!(groups.display_app(helper, true).is_none());
        }
        // Only the helper has a socket. Keep the bundle icon but target the helper.
        data.report.rows = vec![data.report.rows[2]];
        groups.rebuild(data, &[0], false, None);
        assert_eq!(groups.display_app(helper, false).unwrap().id, 7);
        let socket = groups.socket(&[0], 0).unwrap();
        assert_eq!(data.report.rows[socket].key, helper.key);
        groups.index.mock(main, 8, "Example", None);
        groups.rebuild(data, &[0], false, None);
        assert_eq!(groups.display_app(helper, false).unwrap().id, 7);
        let mut reused = helper.clone();
        reused.key.start = Start::Mach(12345);
        assert!(groups.display_app(&reused, false).is_none());
        let mut changed = helper.clone();
        changed.uid = other.uid;
        assert!(groups.display_app(&changed, false).is_none());
    }

    #[test]
    fn app_groups_use_bundle_and_uid_filter_before_counting_and_keep_pins() {
        let mut app = fixture::fixture();
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.set_grouping(Grouping::App);
        let data = panel.sample.as_ref().unwrap();
        let p = &data.snapshot.rows;
        for (i, id) in [(0, 7), (1, 7), (2, 7), (4, 8)] {
            panel.groups.index.mock(&p[i], id, "Example", None);
        }
        let pin = data.report.rows[2];
        panel.pinned = Some(pin);
        panel.refresh(None);
        let g = panel.groups.header(0).unwrap();
        assert_eq!(g.len(), 3);
        assert_eq!(g.first(), 2);
        assert_eq!(panel.groups.len(&panel.rows), 6);
        panel.query = "example".into();
        panel.refresh(None);
        assert_eq!(panel.rows.len(), 7);
        assert_eq!(panel.groups.socket(&panel.rows, 1), Some(2));
        assert_eq!(panel.groups.header(4).unwrap().len(), 3);
        panel.refresh(Some(501));
        assert_eq!(panel.rows.len(), 6);
        panel.toggle_listeners();
        panel.refresh(Some(501));
        assert_eq!(panel.counts, [2, 0, 0]);
        assert_eq!(panel.groups.header(0).unwrap().len(), 2);
        panel.set_grouping(Grouping::Flat);
        panel.query.clear();
        panel.refresh(None);
        assert_eq!(panel.groups.socket(&panel.rows, 0), Some(2));
        assert_eq!(panel.groups.len(&panel.rows), 3);
    }

    #[test]
    fn connection_group_controls_are_independent_and_headers_never_target_a_process() {
        use cpui::{Context, Offscreen};
        for (width, dark) in [(860., false), (1280., true)] {
            let mut app = fixture::fixture();
            app.prefs.tree = true;
            app.show_connections();
            let mut ctx = Context::new(style::theme(dark));
            ctx.set_title_bar_insets(cpui::TitleBarInsets::new(90., 0., 32.));
            let mut screen = Offscreen::new(width, 560., 1.).unwrap();
            ctx.frame(&mut screen, &mut app);
            ctx.input.push_shortcut(Shortcut::command('3'));
            ctx.frame(&mut screen, &mut app);
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.prefs.connection_grouping, Grouping::Process);
            crate::tests::save(&screen, &format!("group-process-{width}"));
            ctx.input.pointer = Some((118., 82.));
            ctx.input.secondary = true;
            ctx.frame(&mut screen, &mut app);
            assert!(app.connections.as_ref().unwrap().menu_target.is_none());
            assert!(app.active_key().is_none());
            crate::tests::press_at(
                &mut ctx,
                &mut screen,
                &mut app,
                style::CONTENT_INSET + 10.,
                82.,
            );
            assert!(
                app.connections
                    .as_ref()
                    .unwrap()
                    .groups
                    .header(0)
                    .unwrap()
                    .expanded
            );
            assert!(app.active_key().is_none());
            ctx.input.push_key(Key::Right);
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.active_key().unwrap().pid, 3005);
            ctx.input.push_key(Key::Left);
            ctx.frame(&mut screen, &mut app);
            assert!(app.active_key().is_none());
            ctx.input.push_shortcut(Shortcut::command('9'));
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.prefs.connection_grouping, Grouping::App);
            let panel = app.connections.as_mut().unwrap();
            let p = &panel.sample.as_ref().unwrap().snapshot.rows;
            for i in [0, 1, 4] {
                panel.groups.index.mock(&p[i], 7, "Example", None);
            }
            panel.dirty = true;
            ctx.frame(&mut screen, &mut app);
            crate::tests::press_at(
                &mut ctx,
                &mut screen,
                &mut app,
                style::CONTENT_INSET + 10.,
                82.,
            );
            assert!(
                app.connections
                    .as_ref()
                    .unwrap()
                    .groups
                    .header(0)
                    .unwrap()
                    .expanded
            );
            crate::tests::save(&screen, &format!("group-app-{width}"));
            ctx.input.push_shortcut(Shortcut::command('9'));
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.prefs.connection_grouping, Grouping::Flat);
            assert!(app.prefs.tree && !app.prefs.apps);
        }
    }

    #[test]
    fn menu_copies_the_hit_and_drops_reused_descriptors() {
        use ConnectionAction::*;
        let mut app = fixture::fixture();
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.refresh(None);
        let hit = panel.sample.as_ref().unwrap().report.rows[4];
        let listener = panel.sample.as_ref().unwrap().report.rows[2];
        panel.selected = Some(listener);
        for (action, expected) in [
            (Name, "Safari"),
            (Pid, "3005"),
            (LocalIp, "192.0.2.10"),
            (LocalPort, "58132"),
            (RemoteIp, "203.0.113.4"),
            (RemotePort, "443"),
            (Endpoints, "192.0.2.10:58132 → 203.0.113.4:443"),
        ] {
            app.connections.as_mut().unwrap().menu_target = Some(hit);
            assert_eq!(app.connection_action(action).as_deref(), Some(expected));
            assert_eq!(app.connection_action(action), None);
        }
        app.connections.as_mut().unwrap().menu_target = Some(listener);
        assert_eq!(app.connection_action(RemoteIp), None);
        app.connections.as_mut().unwrap().menu_target = Some(listener);
        app.connection_action(Pin);
        let panel = app.connections.as_mut().unwrap();
        panel.refresh(None);
        assert_eq!(panel.rows[0], 2);
        panel.query = "Safari".into();
        panel.refresh(None);
        assert_eq!(panel.pinned, Some(listener));
        assert!(!panel.rows.contains(&2));
        panel.query.clear();
        panel.sample.as_mut().unwrap().report.rows[2].generation += 1;
        panel.refresh(None);
        assert!(panel.pinned.is_none() && panel.selected.is_none());
    }

    #[test]
    fn menu_rejects_changed_owner_or_selection() {
        let mut app = fixture::fixture();
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.refresh(None);
        let mut stale = panel.sample.as_ref().unwrap().report.rows[0];
        panel.selected = Some(stale);
        assert!(panel.live_owner(stale.key, Duration::from_secs(10)));
        assert!(!panel.live_owner(stale.key, Duration::ZERO));
        stale.key.start = Start::Mach(9999);
        panel.menu_target = Some(stale);
        app.connection_action(ConnectionAction::Reveal);
        let panel = app.connections.as_mut().unwrap();
        panel.menu_target = Some(stale);
        panel.selected = Some(stale);
        app.connection_action(ConnectionAction::Reveal);
        assert!(app.connections.is_some());
        assert!(app.view.selected.is_none());
    }

    #[test]
    #[ignore = "set PULSE_TEST_CONNECTION_APP to a test bundle with two loopback listeners in separate processes"]
    fn live_connection_app_group() {
        use cpui::{Context, Offscreen};
        let bundle = std::env::var("PULSE_TEST_CONNECTION_APP").unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = Pulse {
            monitor: Some(Monitor::start(pulse_macos::Mac::default, move || {
                let _ = tx.send(());
            })),
            ..Pulse::default()
        };
        app.schedule();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.collect();
        app.show_connections();
        app.toggle_apps();
        let panel = app.connections.as_mut().unwrap();
        panel.query = bundle;
        panel.toggle_listeners();
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(1120., 560., 1.).unwrap();
        for _ in 0..100 {
            ctx.frame(&mut screen, &mut app);
            let panel = app.connections.as_ref().unwrap();
            if let Some(g) = panel.groups.header(0) {
                assert_eq!(g.len(), 2);
                assert_eq!(panel.owners.len(), 2);
                assert_eq!(panel.groups.count(), 1);
                let sockets = &panel.sample.as_ref().unwrap().report.rows;
                assert!(panel.rows.iter().all(|&i| sockets[i].local.is_loopback()));
                ctx.frame(&mut screen, &mut app);
                crate::tests::save(&screen, "live-app");
                app.toggle_tree();
                ctx.frame(&mut screen, &mut app);
                let panel = app.connections.as_mut().unwrap();
                assert!(panel.rows.is_empty()); // app name, not process name
                assert!(!panel.groups.index.busy());
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("expected one verified application group");
    }

    #[test]
    #[ignore = "requires Darwin process sampling and loopback"]
    fn live_connections_table() {
        use cpui::{Context, Offscreen};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        let mut app = Pulse {
            monitor: Some(Monitor::start(pulse_macos::Mac::default, move || {
                let _ = tx.send(());
            })),
            ..Pulse::default()
        };
        app.schedule();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.collect();
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(860., 560., 1.).unwrap();
        app.show_connections();
        let panel = app.connections.as_mut().unwrap();
        panel.query = port.to_string();
        panel.toggle_listeners();
        let mut wait_for_result = |app: &mut Pulse| {
            for _ in 0..60 {
                ctx.frame(&mut screen, app);
                if app.connections.as_ref().unwrap().pending.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("connections worker timeout");
        };
        wait_for_result(&mut app);
        let contains_self = |app: &Pulse| {
            app.connections
                .as_ref()
                .unwrap()
                .owners
                .iter()
                .any(|key| key.pid as u32 == std::process::id())
        };
        assert!(contains_self(&app));
        app.paused = true;
        app.schedule();
        drop(listener);
        wait_for_result(&mut app);
        assert!(contains_self(&app));
        app.paused = false;
        app.schedule();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.collect();
        wait_for_result(&mut app);
        assert!(!contains_self(&app));
        app.switch_page(Page::Cpu);
        assert!(app.connections.is_none());
    }

    #[test]
    fn switching_to_connections_releases_shared_labels_without_replacing_the_handle() {
        let mut app = fixture::fixture();
        let s = app.snapshot.as_ref().unwrap().clone();
        let p = &s.rows[0];
        let subscriber = app.index.labels.clone();
        app.index.mock(p, 7, "Demo", Some("渲染进程"));
        assert_eq!(subscriber.get(p), Some("渲染进程"));
        app.show_connections();
        assert_eq!(subscriber.get(p), None);
        app.switch_page(Page::Cpu);
        app.index.mock(p, 7, "Demo", Some("主进程"));
        assert_eq!(subscriber.get(p), Some("主进程"));
        app.enter_background();
        assert_eq!(subscriber.get(p), None);
    }

    #[test]
    fn search_sort_scope_and_release() {
        let mut app = fixture::fixture();
        app.switch_page(Page::Network);
        app.query = "node".into();
        app.show_connections();
        assert!(!app.network.load(Ordering::Relaxed));
        let panel = app.connections.as_mut().unwrap();
        panel.refresh(None);
        assert_eq!(panel.counts, [3, 6, 1]);
        assert_eq!(panel.rows[0], 4);
        let sockets = &panel.sample.as_ref().unwrap().report.rows;
        assert_eq!(endpoints(sockets[2]), "[::1]:5173");
        assert_eq!(endpoints(sockets[4]), "192.0.2.10:58132 → 203.0.113.4:443");
        for (text, n) in [
            ("8080", 3),
            ("80", 0),
            ("3001", 2),
            ("::1", 2),
            ("203.0.113", 2),
            ("UDP", 1),
            ("NoDe", 3),
            ("已连接", 6),
        ] {
            panel.query = text.into();
            panel.refresh(None);
            assert_eq!(panel.rows.len(), n, "{text}");
        }
        panel.query.clear();
        panel.refresh(Some(501));
        assert_eq!(panel.counts, [3, 6, 0]);
        panel.toggle_listeners();
        panel.sort = Sort::ascending(4);
        panel.refresh(None);
        assert_eq!(panel.rows, [2, 0, 8]);
        app.switch_page(Page::Network);
        assert!(app.connections.is_none());
        assert!(app.network.load(Ordering::Relaxed));
        assert_eq!(app.query, "node");
        app.show_connections();
        app.enter_background();
        assert!(app.connections.as_ref().unwrap().sample.is_none());
        assert!(!app.network.load(Ordering::Relaxed));
    }
}
