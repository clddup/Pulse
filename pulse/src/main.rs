mod background;
mod charts;
mod command;
mod detail;
mod exit;
#[cfg(any(test, feature = "lifecycle-test"))]
mod fixture;
mod prefs;
mod style;
use chrono::{DateTime, Local};
use cpui::{
    Align, App, AppControl, IconName, Key, Options, Shortcut, Sort, SortDirection, TableColumn, Ui,
};
use prefs::Prefs;
use pulse_core::*;
use pulse_macos::toolbar::Toolbar;
const STATUS_HEIGHT: f32 = 30.;
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

fn clock(time: SystemTime) -> String {
    DateTime::<Local>::from(time).format("%H:%M:%S").to_string()
}
fn sample_clock(time: SystemTime, period: Duration) -> String {
    if period < Duration::from_secs(1) {
        DateTime::<Local>::from(time)
            .format("%H:%M:%S%.3f")
            .to_string()
    } else {
        clock(time)
    }
}
fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1_073_741_824. {
        format!("{:.2} GiB", n / 1_073_741_824.)
    } else if n >= 1_048_576. {
        format!("{:.1} MiB", n / 1_048_576.)
    } else if n >= 1024. {
        format!("{:.0} KiB", n / 1024.)
    } else {
        format!("{n} B")
    }
}
fn display<T>(v: Field<T>, f: impl FnOnce(T) -> String) -> String {
    v.map(f).unwrap_or_else(|e| e.label().to_owned())
}
fn amount(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1_048_576 {
        format!("{:.1} KiB", n as f64 / 1024.)
    } else {
        bytes(n)
    }
}
fn rate(n: f64) -> String {
    format!("{}/s", amount(n.round() as u64))
}
fn power(mw: f64) -> String {
    if mw >= 1000. {
        format!("{:.2} W", mw / 1000.)
    } else {
        format!("{mw:.1} mW")
    }
}
fn reason(p: &Process, c: Column) -> Option<Missing> {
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
fn cell(p: &Process, c: Column, uid: u32) -> String {
    if let Some(e) = reason(p, c) {
        return if e == Missing::Baseline {
            "采样中"
        } else {
            "—"
        }
        .into();
    }
    match c {
        Column::Name => p.name.clone().unwrap(),
        Column::Pid => p.key.pid.to_string(),
        Column::Cpu => format!("{:.1}", p.cpu.unwrap()),
        Column::Memory => bytes(p.memory.unwrap()),
        Column::Rss => bytes(p.rss.unwrap()),
        Column::User => match p.uid.unwrap() {
            u if uid == u => "本人".into(),
            0 => "系统".into(),
            u => format!("UID {u}"),
        },
        Column::Threads => p.threads.unwrap().to_string(),
        Column::Energy => format!("{:.2} J", c.counter(p).unwrap() as f64 / 1e9),
        Column::Power => power(c.rate(p).unwrap()),
        Column::Wakes => format!("{:.1}", c.rate(p).unwrap()),
        Column::Read | Column::Write | Column::Received | Column::Sent => {
            amount(c.counter(p).unwrap())
        }
        Column::ReadRate | Column::WriteRate | Column::Download | Column::Upload => {
            rate(c.rate(p).unwrap())
        }
        Column::Parent => p.ppid.unwrap().to_string(),
        Column::Start => DateTime::<Local>::from(
            SystemTime::UNIX_EPOCH + Duration::from_micros(p.started.unwrap()),
        )
        .format("%Y-%m-%d %H:%M:%S")
        .to_string(),
        Column::Time => {
            let sec = p.cpu_ns.unwrap() / 10_000_000;
            format!("{}:{:02}.{:02}", sec / 6000, sec / 100 % 60, sec % 100)
        }
    }
}
#[derive(Default)]
struct Pulse {
    prefs: Prefs,
    persist_prefs: bool,
    native: Option<Toolbar>,
    area: Option<cpui::Response>,
    monitor: Option<Monitor>,
    mcp: Option<pulse_mcp::Server>,
    network: Arc<std::sync::atomic::AtomicBool>,
    details: Option<detail::Details>,
    exits: exit::Exits,
    snapshot: Option<Arc<Snapshot>>,
    error: Option<Missing>,
    history: charts::History,
    icons: style::Icons,
    view: View,
    query: String,
    mine: bool,
    paused: bool,
    background: bool,
    idle: bool,
    uid: u32,
    menu: bool,
    row_target: Option<ProcessKey>,
    reset_scroll: bool,
    reveal_selection: bool,
}
impl Pulse {
    fn save_preferences(&self) {
        if self.persist_prefs && self.prefs.save().is_err() {
            eprintln!("Pulse: 无法保存偏好");
            if let Some(bar) = &self.native {
                bar.settings_save_failed();
            }
        }
    }
    fn period(&self) -> Duration {
        Duration::from_secs_f64(self.prefs.seconds)
    }
    fn change_interval(&mut self, period: Duration) {
        if self.period() == period {
            return;
        }
        self.prefs.seconds = period.as_secs_f64();
        if !self.paused
            && !self.idle
            && let Some(monitor) = &self.monitor
        {
            monitor.retime(period);
        }
        self.publish_mcp();
        self.save_preferences();
    }
    fn schedule(&mut self) {
        let period = (!self.paused).then(|| self.period());
        if let Some(m) = &mut self.monitor {
            m.set(period)
        }
        self.history.interrupt(self.period());
        self.publish_mcp();
        self.status(None);
    }
    fn collect(&mut self) {
        let Some(update) = self.monitor.as_ref().and_then(Monitor::take) else {
            return;
        };
        for sample in update.trends {
            self.history.push_sample(sample);
        }
        match update.data {
            Ok(s) => {
                self.snapshot = Some(s);
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
                self.history.interrupt(self.period());
            }
        }
        self.publish_mcp();
        self.status(self.snapshot.as_deref());
    }
    fn clear_search(&mut self) {
        self.query.clear();
        self.reset_scroll = true;
        if let Some(bar) = &self.native {
            bar.clear();
        }
    }
    fn clear_filters(&mut self) {
        self.clear_search();
        self.mine = false;
    }

    fn take_row_target(&mut self) -> Option<ProcessKey> {
        self.row_target.take().filter(|&key| {
            self.view.selected == Some(key)
                && self.snapshot.as_ref().is_some_and(|s| s.get(key).is_some())
        })
    }

    fn toggle_tree(&mut self) {
        self.prefs.tree = !self.prefs.tree;
        self.reveal_selection = true;
    }
    fn switch_page(&mut self, page: Page) {
        if self.prefs.page == page {
            return;
        }
        self.prefs.page = page;
        self.network
            .store(page == Page::Network, std::sync::atomic::Ordering::Relaxed);
        self.reveal_selection = true;
        self.reset_scroll = true;
    }
    fn controls(&mut self, ui: &mut Ui) -> (bool, bool) {
        use pulse_macos::toolbar::Action;
        // Offscreen targets and hosts without an AppKit window still support search.
        if self.native.is_none() {
            return ui.row().w_fill().px(10).h(38).gap(10).children(|ui| {
                let info = ui
                    .button("信息")
                    .small()
                    .ghost()
                    .icon(IconName::Info)
                    .disabled(self.view.selected.is_none())
                    .clicked();
                if ui
                    .button(if self.paused { "继续" } else { "暂停" })
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.paused = !self.paused;
                    self.schedule();
                }
                if ui
                    .button(if self.prefs.tree {
                        "列表"
                    } else {
                        "进程树"
                    })
                    .small()
                    .ghost()
                    .clicked()
                    || ui.shortcut_pressed(Shortcut::command('3'))
                {
                    self.toggle_tree();
                }
                ui.spacer();
                let mut page = self.prefs.page;
                ui.segmented(&mut page).small().children(|g| {
                    for p in Page::ALL {
                        g.item(p, p.title());
                    }
                });
                self.switch_page(page);
                if ui
                    .button(if self.mine { "本人" } else { "全部" })
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.mine = !self.mine;
                    self.reset_scroll = true;
                }
                ui.spacer();
                let input = ui
                    .text_input(&mut self.query)
                    .small()
                    .w(210)
                    .placeholder("进程名称或 PID")
                    .icon(IconName::Search)
                    .clearable()
                    .response();
                if ui.shortcut_pressed(Shortcut::command('f')) {
                    ui.focus(&input);
                    ui.select_text(&input, 0..self.query.len());
                }
                self.reset_scroll |= input.changed();
                (
                    input.submitted() || (input.focused() && ui.key_pressed(Key::Down)),
                    info || ui.shortcut_pressed(Shortcut::command('i')),
                )
            });
        }
        let (mut focus, mut open) = (false, false);
        while let Some(event) = self.native.as_ref().and_then(Toolbar::next_action) {
            match event {
                Action::Page(page) => self.switch_page(page),
                Action::Query(q) => {
                    self.reset_scroll |= self.query != q;
                    self.query = q;
                }
                Action::Info => open = true,
                Action::Stop => {
                    if let Some(key) = self.view.selected {
                        self.ask_exit(key, false);
                    }
                }
                Action::RowStop => {
                    if let Some(key) = self.take_row_target() {
                        self.ask_exit(key, false);
                    }
                }
                Action::ExitDecision(id, confirmed) => self.decide_exit(id, confirmed),
                Action::ClearFilters => self.clear_filters(),
                Action::RowInfo => open |= self.take_row_target().is_some(),
                Action::RowCopyPid => {
                    if let Some(key) = self.take_row_target() {
                        ui.copy_text(key.pid);
                    }
                }
                Action::RowCancel => self.row_target = None,
                Action::ToggleTree => self.toggle_tree(),
                Action::Results => focus = true,
                Action::Pause => {
                    self.paused = !self.paused;
                    self.schedule();
                }
                Action::Interval(period) => self.change_interval(period),
                Action::Mine(mine) => {
                    self.mine = mine;
                    self.reset_scroll = true;
                }
                Action::Appearance(index) => {
                    self.prefs.theme = index;
                    ui.set_appearance(self.prefs.appearance());
                    self.save_preferences();
                }
                Action::Column(i) => {
                    let column = self.prefs.page.columns()[i];
                    let layout = self.prefs.layout_mut();
                    layout.shown[i] = !layout.shown[i];
                    if !layout.shown[i] && layout.sort == column {
                        layout.sort = Column::Name;
                        layout.desc = false;
                    }
                }
                Action::Reset => {
                    if self.prefs.tree {
                        self.toggle_tree();
                    }
                    *self.prefs.layout_mut() = prefs::Layout::new(self.prefs.page);
                }
            }
        }
        (focus, open)
    }
    fn attach(&mut self, app: &AppControl) {
        self.icons.prepare_placeholder();
        if self.native.is_none() {
            let w = app.waker();
            self.native = Toolbar::install(self.prefs.size, move || w.wake());
            if self.native.is_some()
                && self.persist_prefs
                && self.prefs.mcp_enabled
                && self.mcp.is_none()
            {
                self.set_mcp(true);
            }
            if let Some(bar) = &self.native {
                bar.set_background_interval(self.prefs.background_seconds);
                bar.set_mcp(self.mcp.is_some(), false);
                if self.persist_prefs
                    && std::mem::take(&mut self.prefs.mcp_reconfirm)
                    && !self.prefs.mcp_enabled
                {
                    self.save_preferences();
                    bar.confirm_mcp_upgrade();
                }
                if self.background {
                    self.background = bar.set_background(true);
                }
            }
        }
    }
    fn refresh_view(&mut self, s: &Snapshot, frozen: bool) {
        if !frozen || self.view.keys.is_empty() || self.reveal_selection {
            let prefs = self.prefs.layout();
            self.view.set_tree(self.prefs.tree);
            self.view.refresh(
                s,
                &self.query,
                self.mine.then_some(self.uid),
                prefs.sort,
                prefs.desc,
            );
        }
    }
    fn table(&mut self, ui: &mut Ui, s: &Snapshot, focus: bool, mut open: bool) {
        let tree = self.prefs.tree;
        let page = self.prefs.page;
        let prefs = self.prefs.layout_mut();
        if self.view.keys.is_empty() {
            self.area = None;
            if self.native.is_some() {
                return;
            }
            let mut empty = ui.theme();
            empty.radius = 8.;
            ui.with_theme(empty, |ui| {
                ui.column()
                    .fill()
                    .items_center()
                    .justify_center()
                    .gap(12)
                    .children(|ui| {
                        ui.text("没有匹配的进程").muted();
                        if ui.button("清除筛选").small().outline().clicked() {
                            self.clear_filters();
                        }
                    })
            });
            return;
        }
        let available = page.columns();
        let slots: Vec<_> = (0..available.len()).filter(|&i| prefs.shown[i]).collect();
        let cols: Vec<_> = slots.iter().map(|&i| available[i]).collect();
        let mut widths: Vec<_> = slots.iter().map(|&i| prefs.widths[i]).collect();
        let columns: Vec<_> = cols
            .iter()
            .map(|&c| {
                let title = if tree && c == Column::Name {
                    "进程树"
                } else {
                    c.title()
                };
                let col = TableColumn::new(title).sortable().resizable();
                if c == Column::Name {
                    col.w_fill()
                } else {
                    let width = if page == Page::Cpu {
                        [0, 108, 136, 94, 94, 106, 84, 126, 115, 170][c as usize]
                    } else {
                        match c {
                            Column::Pid
                            | Column::User
                            | Column::Threads
                            | Column::Cpu
                            | Column::Parent => 76,
                            Column::Start => 170,
                            _ => 110,
                        }
                    };
                    col.w(width).align(Align::End)
                }
            })
            .collect();
        let mut sort = cols.iter().position(|&c| c == prefs.sort).map(|i| {
            if prefs.desc {
                Sort::descending(i)
            } else {
                Sort::ascending(i)
            }
        });
        if focus {
            self.view.selected = self.view.first_match;
        }
        let mut selected = self
            .view
            .selected
            .and_then(|key| self.view.keys.iter().position(|k| *k == key));
        let mut toggle = None;
        if tree
            && self.area.as_ref().is_some_and(|a| a.focused())
            && let Some(i) = selected
            && let Some(row) = self.view.tree_row(i)
        {
            if ui.take_key(Key::Left) {
                if row.expanded == Some(true) {
                    toggle = Some(i);
                } else if row.depth > 0 {
                    selected = (0..i)
                        .rev()
                        .find(|&j| self.view.tree_row(j).is_some_and(|r| r.depth < row.depth));
                    self.reveal_selection = true;
                }
            } else if ui.take_key(Key::Right) {
                match row.expanded {
                    Some(false) => toggle = Some(i),
                    Some(true) => {
                        selected = Some(i + 1);
                        self.reveal_selection = true;
                    }
                    None => {}
                }
            }
        }
        // CPUI reveals a changed single-row cursor, even if only the sort
        // order changed. Paint the identity's highlight separately; only
        // seed the navigation cursor for an explicit keyboard action.
        let navigating = ui.input().keys.iter().any(|key| {
            matches!(
                key,
                Key::Up
                    | Key::Down
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Home
                    | Key::End
                    | Key::Enter
            )
        });
        let mut cursor = if navigating { selected } else { None };
        let mut highlight = selected.into_iter().collect();
        let table = ui
            .table(&columns, self.view.keys.len())
            .h_fill()
            .row_height(style::ROW)
            .selected(&mut cursor)
            .sort(&mut sort)
            .column_widths(&mut widths);
        let table = if navigating {
            table
        } else {
            table.selection(&mut highlight)
        };
        let response = table.show(|row, i| {
            let Some(p) = s.get(self.view.keys[i]) else {
                row.text("身份已失效").muted();
                return;
            };
            for &col in &cols {
                if col == Column::Name {
                    row.cell(|ui| {
                        let branch = self.view.tree_row(i);
                        let indent = branch.map_or(0, |r| {
                            r.depth.min(12) * 16 + if r.expanded.is_none() { 20 } else { 0 }
                        });
                        ui.row()
                            .w_fill()
                            .items_center()
                            .pl(indent as f32)
                            .gap(9)
                            .children(|ui| {
                                if let Some(expanded) = branch.and_then(|r| r.expanded) {
                                    ui.row().items_center().gap(0).children(|ui| {
                                        if style::disclosure(ui, expanded) {
                                            toggle = Some(i);
                                        }
                                        self.icons.row(ui, p);
                                    });
                                } else {
                                    self.icons.row(ui, p);
                                }
                                let value = p.name.as_deref().unwrap_or("—");
                                let name = ui.text(value).font_normal().w_fill().truncate();
                                let name = if branch.is_some_and(|r| r.context) {
                                    name.muted()
                                } else {
                                    name
                                };
                                name.tooltip(p.name.as_deref().unwrap_or_else(|e| e.label()));
                            });
                    });
                } else if let Some(e) = reason(p, col) {
                    row.text(cell(p, col, self.uid)).muted().tooltip(e.label());
                } else {
                    let text = match col {
                        Column::Pid => row.text(p.key.pid),
                        Column::Cpu => row.text(format_args!("{:.1}", p.cpu.unwrap())),
                        Column::Threads => row.text(p.threads.unwrap()),
                        Column::User if p.uid == Ok(self.uid) => row.text("本人"),
                        _ => row.text(cell(p, col, self.uid)),
                    }
                    .text_size(13)
                    .tabular_nums(true)
                    .truncate();
                    match col {
                        Column::Memory => {
                            text.tooltip("物理内存占用 · phys_footprint");
                        }
                        Column::Rss => {
                            text.tooltip("常驻集大小 · RSS，不与内存相加");
                        }
                        Column::Cpu => {
                            text.tooltip("单个核心满载为 100%");
                        }
                        Column::Energy | Column::Power => {
                            text.tooltip("进程能量计数及其区间平均功率，不是系统的相对能耗评分");
                        }
                        Column::Wakes => {
                            text.tooltip("每秒闲置唤醒次数，取相邻样本差值");
                        }
                        Column::Received | Column::Sent => {
                            text.tooltip("nettop 报告的进程收发量，不等于整机物理接口合计");
                        }
                        Column::Read | Column::Write => {
                            text.tooltip("进程累计磁盘 I/O，与设备层计数口径不同");
                        }
                        _ => {}
                    }
                }
            }
        });
        self.area = Some(response.response());
        if focus || toggle.is_some() {
            ui.focus(&response.response());
        }
        if (focus || self.reveal_selection)
            && let Some(i) = selected
        {
            ui.scroll_to_row(&response.response(), i);
        } else if self.reset_scroll || self.reveal_selection {
            ui.set_scroll_offset(&response.response(), 0);
        }
        self.reset_scroll = false;
        self.reveal_selection = false;
        if response.sort_changed() {
            // CPUI cycles descending to None; Pulse always has a sort column.
            let sort = sort.unwrap_or_else(|| {
                Sort::ascending(cols.iter().position(|c| *c == prefs.sort).unwrap_or(0))
            });
            prefs.sort = cols[sort.column];
            prefs.desc = sort.direction == SortDirection::Descending;
            ui.request_repaint();
        }
        for (i, w) in slots.into_iter().zip(widths) {
            prefs.widths[i] = w;
        }
        if let Some(i) = toggle {
            self.view.toggle_branch(i);
            ui.request_repaint();
            return;
        }
        // Empty space yields no cursor. A second single click toggles the
        // row off, but a double click still inspects it and right-click keeps it.
        let next = if let Some(i) = response.activated() {
            Some(i)
        } else if response.response().clicked() {
            cursor.filter(|&i| Some(i) != selected)
        } else {
            cursor.or(selected)
        };
        self.view.selected = next
            .and_then(|i| self.view.keys.get(i).copied())
            .filter(|k| s.get(*k).is_some());
        open |= response.activated().is_some();
        if let Some(bar) = &self.native {
            // The table reports a secondary selection only for a hit row.
            // Pin its identity, never its index, until AppKit returns.
            if response.response().secondary_clicked()
                && cursor.is_some()
                && let Some(key) = self.view.selected
                && let Some((x, y)) = ui.pointer()
            {
                let (w, h) = ui.window_size();
                if w > 0. && h > 0. && bar.row_menu(x / w, y / h, self.can_stop(key)) {
                    self.row_target = Some(key);
                    ui.request_repaint();
                }
            }
        } else {
            self.menu |= ui
                .context_menu(&response.response())
                .children(|ui| {
                    if ui
                        .menu_item("进程信息")
                        .icon(IconName::Info)
                        .disabled(self.view.selected.is_none())
                        .clicked()
                    {
                        open = true;
                    }
                    if ui
                        .menu_item("复制 PID")
                        .disabled(self.view.selected.is_none())
                        .clicked()
                        && let Some(k) = self.view.selected
                    {
                        ui.copy_text(k.pid);
                    }
                })
                .is_some();
        }
        if open && let Some(p) = self.view.selected.and_then(|k| s.get(k)) {
            let d = self
                .details
                .get_or_insert_with(|| detail::Details::new(ui.waker()));
            d.open(ui, p, s.parent(p).map(|q| q.key));
        }
    }
}
impl App for Pulse {
    fn update(&mut self, app: &mut AppControl) {
        if !self.session(app) {
            return;
        }
        self.attach(app);
        if self.monitor.is_none() {
            let w = app.waker();
            let network = self.network.clone();
            network.store(
                self.prefs.page == Page::Network,
                std::sync::atomic::Ordering::Relaxed,
            );
            self.monitor = Some(Monitor::start(
                move || pulse_macos::Mac::with_network(network),
                move || w.wake(),
            ));
            self.schedule();
        }
        if let Some(d) = &mut self.details {
            d.receive(app.windows());
        }
        self.collect();
        if !app.windows().contains(&detail::window()) {
            // Disconnect the worker and release any queued launch data.
            self.details = None;
            self.icons.close_inspector();
        }
        if let Some(s) = self.snapshot.as_deref() {
            self.icons.resolve(s);
        }
    }
    fn close_requested(&mut self, window: cpui::Window) -> bool {
        if window == cpui::Window::MAIN {
            self.save_preferences();
        }
        true
    }
    fn ui(&mut self, ui: &mut Ui) {
        if ui.window() == detail::window() {
            let deadline = 2 * self.period();
            let can_stop = self
                .details
                .as_ref()
                .and_then(detail::Details::key)
                .is_some_and(|k| self.can_stop(k));
            if let (Some(d), Some(s)) = (&mut self.details, &self.snapshot) {
                let left = deadline.saturating_sub(s.end.elapsed());
                let stale = self.error.is_some() || (!self.paused && left.is_zero());
                if !self.paused && !stale {
                    ui.request_repaint_after(left);
                }
                let state = detail::State {
                    uid: self.uid,
                    stale,
                    can_stop,
                };
                if let Some(key) = d.show(ui, s, state, &mut self.icons, &self.view.keys) {
                    self.ask_exit(key, true);
                    ui.waker().wake();
                }
            }
            return;
        }
        let theme = ui.theme();
        if let Some(bar) = &self.native
            && !ui.window_maximized()
        {
            self.prefs.size = bar.window_size(self.prefs.size);
        }
        let prior_menu = std::mem::take(&mut self.menu) || self.row_target.is_some();
        if !prior_menu && ui.take_key(Key::Escape) {
            if self.query.is_empty() {
                self.view.selected = None;
            } else {
                self.clear_search();
            }
        }
        let (focus, open) = self.controls(ui);
        // The last system-only sample can draw the charts immediately but
        // isn't an empty search result or a process count of zero.
        let snapshot = self.snapshot.clone().filter(|s| !s.rows.is_empty());
        let mut stale = self.error.is_some();
        if let Some(s) = snapshot.as_deref() {
            let tracking =
                self.native.as_ref().is_some_and(Toolbar::tracking) || self.exits.confirming();
            let frozen = ui.input().down
                || ui.input().released
                || ui.input().secondary
                || prior_menu
                || tracking;
            self.refresh_view(s, frozen);
            let mut list = theme;
            list.radius = 0.;
            list.border = theme.border.alpha(0.);
            ui.stack().fill().bg(theme.surface).children(|ui| {
                let offset = self.area.as_ref().map_or(0., |r| ui.scroll_offset(r));
                self.icons.begin(ui, offset);
                if !self.view.keys.is_empty() {
                    style::stripes(ui, offset);
                }
                ui.column().fill().px(style::LIST_INSET).children(|ui| {
                    ui.with_theme(list, |ui| self.table(ui, s, focus, open));
                });
            });
            if frozen && !ui.input().down && !self.menu && self.row_target.is_none() && !tracking {
                ui.request_repaint();
            }
            if !self.paused {
                let remaining = (2 * self.period()).saturating_sub(s.end.elapsed());
                stale |= remaining.is_zero();
                if !stale {
                    ui.request_repaint_after(remaining);
                }
            }
        } else {
            ui.column()
                .fill()
                .items_center()
                .justify_center()
                .children(|ui| {
                    ui.text(if self.paused {
                        "采样已暂停，点击工具栏的继续按钮恢复"
                    } else if stale {
                        "无法读取进程列表"
                    } else {
                        "正在读取进程…"
                    })
                    .muted();
                });
        }
        let can_stop = self.view.selected.is_some_and(|k| self.can_stop(k));
        let interval = self.period();
        if let Some(bar) = &mut self.native {
            let (_, h) = ui.window_size();
            let footer = charts::HEIGHT + 1. + STATUS_HEIGHT;
            bar.empty_state(
                snapshot.is_some() && self.view.keys.is_empty(),
                (h - footer).max(0.) / (2. * h.max(1.)),
            );
            bar.sync(pulse_macos::toolbar::State {
                page: self.prefs.page,
                selected: self.view.selected.is_some(),
                can_stop,
                paused: self.paused,
                mine: self.mine,
                tree: self.prefs.tree,
                interval,
                theme: self.prefs.theme,
                columns: self.prefs.layout().shown,
            });
        }
        self.history.draw(
            ui,
            self.snapshot.as_deref(),
            self.prefs.page,
            self.native.as_ref().filter(|_| self.monitor.is_some()),
            interval,
        );
        ui.separator();
        ui.row()
            .w_fill()
            .h(STATUS_HEIGHT)
            .px(style::CONTENT_INSET)
            .gap(8)
            .text_size(11)
            .tabular_nums(true)
            .children(|ui| {
                if let Some(s) = snapshot.as_deref() {
                    let total = s.rows.len();
                    let count = self.view.matches;
                    ui.text(if self.prefs.tree && !self.query.trim().is_empty() {
                        format!("匹配 {count} / {total} 个进程")
                    } else if self.mine || !self.query.trim().is_empty() {
                        format!("{count} / {total} 个进程")
                    } else {
                        format!("{total} 个进程")
                    });
                    if self.prefs.page == Page::Network {
                        let n = s
                            .rows
                            .iter()
                            .filter(|p| p.resources.network.bytes.is_ok())
                            .count();
                        ui.text(format!("·  {n} 个进程有收发统计")).muted().tooltip(
                            "全表中系统返回收发统计的进程数。— 表示无数据，不代表流量为零。",
                        );
                    } else if s.partial > 0 {
                        ui.text("·").muted();
                        ui.text(format!("{} 个部分可读", s.partial))
                            .muted()
                            .tooltip("— 表示字段不可用，悬停或打开信息查看原因");
                    }
                    ui.spacer();
                    if let Some(message) = self.exits.status(ui) {
                        ui.text(message).font_medium();
                    } else if self.background {
                        ui.text("关闭后后台运行").muted().tooltip(format!(
                            "关窗后每 {} 秒采样 · ⌘Q 退出",
                            self.prefs.background_seconds
                        ));
                    }
                    if self.monitor.is_none() {
                        ui.text("只读预览").muted();
                    }
                    ui.text("·").muted();
                    ui.text(format!("更新于  {}", sample_clock(s.wall, interval)))
                        .muted();
                } else {
                    ui.spacer();
                }
                if self.paused {
                    ui.text("已暂停");
                } else if stale {
                    ui.text(format!(
                        "{} · 已过期",
                        self.error.unwrap_or(Missing::Failed).label()
                    ))
                    .text_color(theme.danger);
                    if ui.button("重试").small().outline().clicked() {
                        self.schedule();
                    }
                } else {
                    if snapshot.as_ref().is_some_and(|s| {
                        s.ticks.is_err()
                            || s.pages.and_then(Pages::used).is_err()
                            || s.total.is_err()
                            || s.swap.is_err()
                    }) && ui.button("重试缺失指标").small().outline().clicked()
                    {
                        self.schedule();
                    }
                    ui.text(format!("每 {} 秒", self.prefs.seconds)).muted();
                }
            });
    }
}
fn options(prefs: &Prefs) -> Options {
    Options::new("Pulse")
        .size(prefs.size.0, prefs.size.1)
        .min_size(860, 560)
        .centered()
        .appearance(prefs.appearance())
        .locale(cpui::Locale::zh_cn())
        .themes(style::theme(false), style::theme(true))
}

#[cfg(feature = "lifecycle-test")]
mod lifecycle;

fn main() -> Result<(), cpui::Error> {
    #[cfg(feature = "lifecycle-test")]
    if std::env::args().nth(1).as_deref() == Some("--sample-window") {
        return lifecycle::preview();
    }
    #[cfg(feature = "lifecycle-test")]
    if std::env::args().nth(1).as_deref() == Some("--lifecycle-test") {
        return lifecycle::run();
    }
    let mut prefs = Prefs::load();
    if std::env::args().any(|s| s == "--tree") {
        prefs.tree = true;
    }
    cpui::run(
        options(&prefs),
        Pulse {
            background: prefs.keep_running || std::env::args().any(|s| s == "--background"),
            prefs,
            persist_prefs: true,
            uid: pulse_macos::my_uid(),
            ..Pulse::default()
        },
    )
}

#[cfg(test)]
mod tests;
