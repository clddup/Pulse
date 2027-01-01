use crate::{cell, command::CommandLine, reason};
use cpui::{Align, IconName, Options, Ui, Waker, Window};
use pulse_core::*;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

type Job = (u64, ProcessKey, Option<ProcessKey>);
struct Launch {
    path: Field<String>,
    cwd: Field<String>,
    commands: [Field<CommandLine>; 2],
}
impl Launch {
    fn unavailable(reason: Missing) -> Self {
        Self {
            path: Err(reason),
            cwd: Err(reason),
            commands: [Err(reason), Err(reason)],
        }
    }
    fn read((_, key, parent): Job) -> Self {
        let path = pulse_macos::path(key);
        let cwd = pulse_macos::working_directory(key);
        let args = pulse_macos::arguments(key);
        let parent_command = match (&args, parent) {
            (Ok(_), Some(parent)) => pulse_macos::arguments(parent).map(CommandLine::new),
            (Err(e), _) => Err(*e),
            (_, None) => Err(Missing::Unsupported),
        };
        Self::from_parts(path, cwd, args, parent_command)
    }

    fn from_parts(
        path: Field<String>,
        cwd: Field<String>,
        args: Field<Vec<Vec<u8>>>,
        parent: Field<CommandLine>,
    ) -> Self {
        Self {
            path,
            cwd,
            commands: [args.map(CommandLine::new), parent],
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Location {
    Directory,
    Executable,
}
impl Location {
    fn labels(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Directory => (
                "工作目录",
                "打开详情时的工作目录。重新打开详情可读取最新目录。",
                "复制工作目录",
            ),
            Self::Executable => (
                "可执行文件",
                "运行中的程序，可能是 Node.js 等解释器。",
                "复制路径",
            ),
        }
    }
}

struct Locations<'a> {
    available: bool,
    finder_error: &'a mut Option<Location>,
}

impl Locations<'_> {
    fn row(
        &mut self,
        ui: &mut Ui,
        kind: Location,
        field: Field<&str>,
        copy: &mut impl FnMut(&mut Ui, &'static str, Option<&str>),
    ) {
        let (title, hint, label) = kind.labels();
        let directory = kind == Location::Directory;
        let path = field
            .ok()
            .filter(|s| self.available && s.starts_with('/') && !s.chars().any(char::is_control));
        ui.key(title, |ui| {
            ui.row()
                .w_fill()
                .h(38)
                .gap(4)
                .items_center()
                .children(|ui| {
                    ui.text(title).w(83).muted().text_size(12).tooltip(hint);
                    let shown = if *self.finder_error == Some(kind) && path.is_some() {
                        "Finder 定位失败，请重新打开详情"
                    } else if let Some(path) = path {
                        path
                    } else if !self.available {
                        "—"
                    } else {
                        field.err().unwrap_or(Missing::Unsupported).label()
                    };
                    ui.text(shown)
                        .w_fill()
                        .text_size(13)
                        .line_clamp(2)
                        .selectable()
                        .tooltip(path.unwrap_or(shown));
                    if ui
                        .button(if directory { "打开" } else { "定位" })
                        .icon(if directory {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .small()
                        .ghost()
                        .disabled(path.is_none())
                        .tooltip(if directory {
                            "在 Finder 中打开工作目录"
                        } else {
                            "在 Finder 中选中文件，不执行"
                        })
                        .clicked()
                        && let Some(path) = path
                    {
                        *self.finder_error =
                            (!pulse_macos::toolbar::show_in_finder(path, directory))
                                .then_some(kind);
                        ui.request_repaint();
                    }
                    copy(ui, label, path);
                });
        });
    }
}

pub const SIZE: (f32, f32) = (586., 561.);
pub fn window() -> Window {
    Window::named("process-inspector")
}

fn options() -> Options {
    crate::window_options("进程信息")
        .size(SIZE.0, SIZE.1)
        .min_size(SIZE.0, SIZE.1)
        .resizable(true)
        .parent(Window::MAIN)
        .centered()
}

fn resources(ui: &mut Ui, own: [String; 3], totals: Option<ResourceTotals>) {
    // A verified leaf needs only the header and its own readings. An
    // unavailable tree is different: keep the warning, not a fictitious row.
    let height = match totals {
        Some(t) if t.members > 1 => 114,
        Some(_) => 61,
        None => 87,
    };
    ui.column().w_fill().h(height).py(5).gap(0).children(|ui| {
        ui.row().h(24).items_center().w_fill().children(|ui| {
            ui.text("范围").w(184).muted().text_size(12);
            for title in ["CPU 占用", "内存", "线程数"] {
                ui.text(title)
                    .w_fill()
                    .text_align(Align::End)
                    .muted()
                    .text_size(12);
            }
        });
        let mut line = |label: &str, values: [String; 3]| {
            ui.row().h(27).items_center().w_fill().children(|ui| {
                ui.text(label).w(184).truncate().tooltip(label);
                for v in values {
                    ui.text(&v)
                        .w_fill()
                        .text_align(Align::End)
                        .font_medium()
                        .tabular_nums(true)
                        .truncate()
                        .selectable()
                        .tooltip(&v);
                }
            });
        };
        line("自身", own);
        let note = if let Some(t) = totals {
            if t.members <= 1 {
                return;
            }
            line(
                &format!("合计 · 自身 + {} 个后代", t.members - 1),
                [
                    t.cpu
                        .map(|v| format!("{v:.1}%"))
                        .unwrap_or_else(|| "—".into()),
                    t.memory.map(crate::bytes).unwrap_or_else(|| "—".into()),
                    t.threads
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "—".into()),
                ],
            );
            format!(
                "可读：CPU {}/{} · 内存 {}/{} · 线程 {}/{}　仅计已核实关系，内存合计不代表独占",
                t.cpu_readable,
                t.members,
                t.memory_readable,
                t.members,
                t.threads_readable,
                t.members
            )
        } else {
            "当前无法核实进程树，未汇总后代资源".to_owned()
        };
        ui.row().w_fill().h(26).items_center().children(|ui| {
            ui.text(&note)
                .w_fill()
                .text_size(12)
                .muted()
                .truncate()
                .tooltip(&note);
        });
    });
}

// Only the inspector's current target is observed. A broken sequence starts
// a new comparison instead of spanning a pause, exec, or missing generation.
#[derive(Default)]
struct MemoryChange {
    first: Option<(Instant, u64)>,
    last: Option<(ProcessKey, u64, Instant)>,
}
impl MemoryChange {
    fn observe(&mut self, s: &Snapshot, p: Option<&Process>) -> Option<(Duration, i128)> {
        let Some((key, at, bytes)) = p
            .filter(|p| p.key.reliable() && p.uid.is_ok() && p.name.is_ok())
            .and_then(|p| Some((p.key, p.at, p.memory.ok()?)))
        else {
            *self = Self::default();
            return None;
        };
        let next = (key, s.generation, at);
        if self.last != Some(next) {
            let continuous = self.last.is_some_and(|(old_key, generation, previous)| {
                old_key == key
                    && generation.checked_add(1) == Some(s.generation)
                    && s.elapsed.is_some()
                    && at > previous
            });
            if !continuous {
                self.first = Some((at, bytes));
            }
            self.last = Some(next);
        }
        let (start, base) = self.first?;
        (at > start).then(|| {
            (
                at.duration_since(start),
                i128::from(bytes) - i128::from(base),
            )
        })
    }
    fn label(&self, value: Option<(Duration, i128)>, paused: bool) -> String {
        let Some((span, delta)) = value else {
            return if paused {
                "已暂停"
            } else if self.first.is_some() {
                "等待下一次采样"
            } else {
                "—"
            }
            .into();
        };
        let sign = match delta.cmp(&0) {
            std::cmp::Ordering::Less => "−",
            std::cmp::Ordering::Greater => "+",
            std::cmp::Ordering::Equal => "",
        };
        format!(
            "过去 {:.1} 秒　{sign}{}",
            span.as_secs_f64(),
            crate::bytes(delta.unsigned_abs() as u64)
        )
    }
}

struct TreeCache {
    generation: u64,
    scope: Option<u32>,
    totals: Option<ResourceTotals>,
}

pub struct State<'a> {
    pub uid: u32,
    pub mine: bool,
    pub users: &'a crate::users::Users,
    pub stale: bool,
    pub paused: bool,
    pub can_stop: bool,
}
pub struct Details {
    tx: SyncSender<Job>,
    rx: Receiver<(Job, Launch)>,
    id: u64,
    target: Option<Process>,
    tree: Option<TreeCache>,
    memory: MemoryChange,
    parent: Option<ProcessKey>,
    launch: Launch,
    revealed: [bool; 2],
    finder_error: Option<Location>,
    copied: Option<(&'static str, Instant)>,
    #[cfg(any(test, feature = "lifecycle-test"))]
    pub sample: bool,
}
impl Details {
    pub fn new(waker: Waker) -> Self {
        let (tx, jobs) = mpsc::sync_channel::<Job>(1);
        let (out, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(job) = jobs.recv() {
                if out.send((job, Launch::read(job))).is_err() {
                    break;
                }
                waker.wake();
            }
        });
        Self {
            tx,
            rx,
            id: 0,
            target: None,
            tree: None,
            memory: MemoryChange::default(),
            parent: None,
            launch: Launch::unavailable(Missing::Baseline),
            revealed: [false; 2],
            finder_error: None,
            copied: None,
            #[cfg(any(test, feature = "lifecycle-test"))]
            sample: false,
        }
    }
    pub fn receive(&mut self, windows: &[Window]) {
        if self.target.is_some() && !windows.contains(&window()) {
            self.target = None;
            self.tree = None;
            self.memory = MemoryChange::default();
            self.parent = None;
            self.launch = Launch::unavailable(Missing::Baseline);
            self.revealed = [false; 2];
            self.finder_error = None;
            self.copied = None;
        }
        for ((id, key, _), launch) in self.rx.try_iter() {
            if id == self.id && self.target.as_ref().is_some_and(|p| p.key == key) {
                self.launch = launch
            }
        }
    }
    fn request(&self, p: &Process) -> Launch {
        #[cfg(any(test, feature = "lifecycle-test"))]
        if self.sample {
            let name = p.name.as_deref().unwrap_or("sample");
            let args = |line: &[&str]| line.iter().map(|s| s.as_bytes().to_vec()).collect();
            return Launch::from_parts(
                Ok(format!("/opt/example/bin/{name}")),
                Ok("/opt/example/Local Tools".into()),
                Ok(args(&[
                    name,
                    "/opt/example/Local Tools/worker.js",
                    "--stdio",
                    "--api-key=demo-only",
                ])),
                self.parent
                    .map(|_| CommandLine::new(args(&["node", "launcher.js", "--port=1234"])))
                    .ok_or(Missing::Unsupported),
            );
        }
        Launch::unavailable(if self.tx.try_send((self.id, p.key, self.parent)).is_ok() {
            Missing::Baseline
        } else {
            Missing::Failed
        })
    }
    pub fn open(&mut self, ui: &mut Ui, p: &Process, parent: Option<ProcessKey>) {
        self.id += 1;
        self.target = Some(p.clone());
        self.tree = None;
        self.memory = MemoryChange::default();
        self.parent = parent;
        self.launch = self.request(p);
        self.revealed = [false; 2];
        self.finder_error = None;
        self.copied = None;
        // Opening an existing window raises it, without changing its position.
        ui.open_window(window(), options());
    }
    pub fn key(&self) -> Option<ProcessKey> {
        self.target.as_ref().map(|p| p.key)
    }
    pub fn show(
        &mut self,
        ui: &mut Ui,
        s: &Snapshot,
        state: State<'_>,
        icons: &mut crate::style::Icons,
        visible: &[ProcessKey],
    ) -> Option<ProcessKey> {
        let State {
            uid,
            mine,
            users,
            stale,
            paused,
            can_stop,
        } = state;
        let mut stop = None;
        if ui.take_key(cpui::Key::Escape) {
            ui.close_window();
            return None;
        }
        let old = self.target.as_mut()?;
        let current = s.get(old.key);
        if let Some(p) = current {
            // exec can replace the image without changing PID/start time.
            // Drop the prior image's launch data and any in-flight result.
            if old.name != p.name || old.uid != p.uid {
                self.memory = MemoryChange::default();
                self.id += 1;
                self.launch = Launch::unavailable(Missing::Changed);
                self.revealed = [false; 2];
                self.finder_error = None;
                self.copied = None;
            }
            old.clone_from(p);
        }
        let p = &*old;
        let change = self
            .memory
            .observe(s, current.filter(|_| !stale && !paused));
        let memory_label = self.memory.label(change, paused);
        let scope = mine.then_some(uid);
        let totals = current.filter(|_| !stale).and_then(|_| {
            if self
                .tree
                .as_ref()
                .is_none_or(|c| c.generation != s.generation || c.scope != scope)
            {
                self.tree = Some(TreeCache {
                    generation: s.generation,
                    scope,
                    totals: s.subtree(p.key, scope),
                });
            }
            self.tree.as_ref()?.totals
        });
        let filtered = current.is_some() && !visible.contains(&p.key);
        let parent = current.and_then(|v| s.parent(v));
        if parent.map(|q| q.key) != self.parent {
            self.launch.commands[1] = Err(Missing::Changed);
            self.revealed[1] = false;
        }
        if parent.is_some_and(|q| q.uid != Ok(uid)) {
            self.launch.commands[1] = Err(Missing::Denied);
            self.revealed[1] = false;
        }
        if stale || filtered || current.is_none() {
            self.revealed = [false; 2];
        }
        if current.is_none() || p.uid != Ok(uid) {
            let error = if current.is_none() {
                Missing::Gone
            } else {
                Missing::Denied
            };
            self.launch.cwd = Err(error);
            self.launch.commands = [Err(error), Err(error)];
            self.revealed = [false; 2];
        }
        let warning = if stale {
            Some("数据已过期")
        } else if current.is_none() {
            let uncertain = !p.key.reliable()
                || s.rows.iter().any(|q| {
                    q.key.pid == p.key.pid
                        && (std::mem::discriminant(&q.key.start)
                            != std::mem::discriminant(&p.key.start)
                            || !q.key.reliable())
                });
            Some(if uncertain {
                "身份未核实 · 上次读数"
            } else {
                "进程已退出 · 上次读数"
            })
        } else if filtered {
            Some("当前列表中不可见")
        } else {
            None
        };
        let value = |col| {
            if let Some(e) = reason(p, col) {
                return e.label().to_owned();
            }
            let mut result = cell(p, col, users);
            if col == Column::Parent
                && let Some(q) = parent
            {
                result = format!("{}  ({result})", cell(q, Column::Name, users));
            }
            if col == Column::Cpu {
                result.push('%');
            }
            result
        };
        let mut copy = |ui: &mut Ui, label: &'static str, text: Option<&str>| {
            let remaining = self
                .copied
                .filter(|(which, _)| *which == label)
                .and_then(|(_, at)| Duration::from_millis(1100).checked_sub(at.elapsed()));
            if let Some(time) = remaining {
                ui.request_repaint_after(time);
            }
            if ui
                .button(label)
                .icon(if remaining.is_some() {
                    IconName::Check
                } else {
                    IconName::Copy
                })
                .small()
                .ghost()
                .icon_only()
                .tooltip(label)
                .disabled(text.is_none() || filtered)
                .clicked()
                && let Some(text) = text
            {
                ui.copy_text(text);
                self.copied = Some((label, Instant::now()));
                ui.request_repaint();
            }
        };
        let theme = ui.theme();
        ui.column().fill().px(20).gap(0).children(|ui| {
            ui.row()
                .w_fill()
                .h(70)
                .gap(11)
                .items_center()
                .children(|ui| {
                    icons.inspector(ui, p, current.is_some());
                    ui.column().w_fill().gap(3).children(|ui| {
                        let name = value(Column::Name);
                        ui.text(&name)
                            .text_size(18)
                            .font_semibold()
                            .w_fill()
                            .truncate()
                            .tooltip(&name);
                        if let Some(message) = warning {
                            ui.text(message).text_size(12).text_color(theme.danger);
                        } else {
                            let user = format!("用户：{}", value(Column::User));
                            ui.text(&user)
                                .text_size(12)
                                .muted()
                                .w_fill()
                                .truncate()
                                .tooltip(&user);
                        }
                    });
                    if ui
                        .button("退出进程…")
                        .small()
                        .ghost()
                        .disabled(!can_stop || warning.is_some())
                        .clicked()
                    {
                        stop = Some(p.key);
                    }
                    ui.row().items_center().gap(2).children(|ui| {
                        ui.text(format!("PID {}", p.key.pid))
                            .muted()
                            .tabular_nums(true);
                        copy(ui, "复制 PID", Some(&p.key.pid.to_string()));
                    });
                });
            ui.separator();
            resources(
                ui,
                [
                    value(Column::Cpu),
                    value(Column::Memory),
                    value(Column::Threads),
                ],
                totals,
            );
            ui.separator();
            ui.column().w_fill().py(8).gap(0).children(|ui| {
                ui.row().w_fill().h(25).items_center().children(|ui| {
                    ui.text("自身内存变化").muted().tooltip(
                        "从打开详情后的首个有效读数开始比较；暂停、断采或身份变化后重新计算。",
                    );
                    ui.text(&memory_label)
                        .tabular_nums(true)
                        .w_fill()
                        .text_align(Align::End)
                        .truncate()
                        .selectable()
                        .tooltip("当前物理内存占用减去起始值，不含后代；净增长不代表内存泄漏。");
                });
                for pair in [
                    [("CPU 时间", Column::Time), ("实际内存", Column::Rss)],
                    [("父进程", Column::Parent), ("启动时间", Column::Start)],
                ] {
                    ui.row().w_fill().gap(28).children(|ui| {
                        for (label, col) in pair {
                            ui.row()
                                .w_fill()
                                .h(25)
                                .items_center()
                                .gap(10)
                                .children(|ui| {
                                    {
                                        let caption = ui.text(label).muted();
                                        if col == Column::Rss {
                                            caption.tooltip(
                                                "常驻集大小 · RSS，包含共享页，不与内存相加",
                                            );
                                        }
                                    }
                                    let v = value(col);
                                    ui.text(&v)
                                        .tabular_nums(true)
                                        .w_fill()
                                        .text_align(Align::End)
                                        .truncate()
                                        .selectable()
                                        .tooltip(&v);
                                });
                        }
                    });
                }
            });
            ui.separator();
            let mut locations = Locations {
                available: warning.is_none(),
                finder_error: &mut self.finder_error,
            };
            ui.column().w_fill().py(4).gap(0).children(|ui| {
                locations.row(
                    ui,
                    Location::Directory,
                    self.launch.cwd.as_deref().map_err(|e| *e),
                    &mut copy,
                );
                locations.row(
                    ui,
                    Location::Executable,
                    self.launch.path.as_deref().map_err(|e| *e),
                    &mut copy,
                );
            });
            for (i, (title, label)) in [
                ("启动命令", "复制完整启动命令"),
                ("父进程启动命令", "复制父进程完整命令"),
            ]
            .into_iter()
            .enumerate()
            {
                ui.separator();
                let command = &self.launch.commands[i];
                let revealed = &mut self.revealed[i];
                ui.key((self.id, i), |ui| {
                    ui.row()
                        .w_fill()
                        .h(36)
                        .items_center()
                        .gap(4)
                        .children(|ui| {
                            ui.text(title).w_fill().text_size(12).font_medium();
                            if let Ok(cmd) = command {
                                if ui
                                    .button(if *revealed {
                                        "隐藏参数"
                                    } else {
                                        "显示完整"
                                    })
                                    .small()
                                    .ghost()
                                    .disabled(warning.is_some())
                                    .tooltip("完整命令可能包含密码或密钥")
                                    .clicked()
                                {
                                    *revealed = !*revealed;
                                    ui.request_repaint();
                                }
                                copy(ui, label, revealed.then_some(cmd.full.as_str()));
                            }
                        });
                    ui.key(*revealed, |ui| {
                        ui.scroll().w_fill().h_fill().scrollbar_gutter().children(
                            |ui| match command {
                                Ok(cmd) => {
                                    let text = if *revealed { &cmd.full } else { &cmd.preview };
                                    ui.text(text.as_str())
                                        .mono()
                                        .w_fill()
                                        .text_size(12)
                                        .line_height(17)
                                        .selectable();
                                }
                                Err(e) => {
                                    let message = if i == 1 && self.parent.is_none() {
                                        "未找到可核实的父进程"
                                    } else {
                                        e.label()
                                    };
                                    ui.text(message).text_size(12).muted();
                                }
                            },
                        );
                    });
                });
            }
        });
        stop
    }
}

#[cfg(test)]
impl Details {
    pub fn member_count(&self) -> Option<usize> {
        Some(self.tree.as_ref()?.totals?.members)
    }
}
#[cfg(test)]
mod memory_tests {
    use super::*;
    use crate::fixture::fixture;

    #[test]
    fn inspector_observes_only_the_open_target_and_clears_on_pause_or_exec() {
        use cpui::{Context, Offscreen, Shortcut};
        use std::sync::Arc;
        let mut app = fixture();
        let mut main = Context::new(crate::style::theme(false));
        let mut list = Offscreen::new(860., 560., 1.).unwrap();
        main.frame(&mut list, &mut app);
        app.view.selected = Some(app.snapshot.as_ref().unwrap().rows[0].key);
        main.input.push_shortcut(Shortcut::command('i'));
        main.frame(&mut list, &mut app);
        let mut info = Context::new(crate::style::theme(false));
        info.set_windows(window(), &[Window::MAIN, window()]);
        let mut panel = Offscreen::new(SIZE.0, SIZE.1, 1.).unwrap();
        let mut render = |app: &mut crate::Pulse| {
            Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().end = Instant::now();
            info.frame(&mut panel, app);
            app.details.as_ref().unwrap().memory.first
        };
        let baseline = render(&mut app).unwrap();
        let advance = |app: &mut crate::Pulse| {
            let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
            s.generation += 1;
            s.elapsed = Some(Duration::from_secs(1));
            s.rows[0].at += Duration::from_secs(1);
            s.rows[0].memory = s.rows[0].memory.map(|n| n + (12 << 20));
        };
        advance(&mut app);
        assert_eq!(render(&mut app), Some(baseline));
        let d = app.details.as_mut().unwrap();
        d.launch = Launch::from_parts(
            Ok("/opt/example/bin/node".into()),
            Ok("/Users/demo/Code/MyApp".into()),
            Ok(vec![b"node".to_vec(), b"index.js".to_vec()]),
            Err(Missing::Unsupported),
        );
        crate::tests::press_at(&mut info, &mut panel, &mut app, SIZE.0 - 84., 381.);
        info.input.pointer = None;
        info.frame(&mut panel, &mut app);
        let d = app.details.as_ref().unwrap();
        assert!(d.revealed[0]);
        assert_eq!(d.launch.cwd.as_deref(), Ok("/Users/demo/Code/MyApp"));
        assert_eq!(d.launch.commands[0].as_ref().unwrap().full, "node index.js");
        crate::tests::save(&panel, "memory-change");
        let mut frame = |app: &mut crate::Pulse| {
            info.frame(&mut panel, app);
            app.details.as_ref().unwrap().memory.first
        };
        app.paused = true;
        assert_eq!(frame(&mut app), None);
        app.paused = false;
        advance(&mut app);
        let restarted = frame(&mut app).unwrap();
        assert_ne!(baseline, restarted);
        advance(&mut app);
        Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().rows[0].name =
            Ok("replacement".into());
        assert_ne!(frame(&mut app).unwrap(), restarted);
        let d = app.details.as_ref().unwrap();
        assert!(!d.revealed[0]);
        assert_eq!(d.launch.cwd, Err(Missing::Changed));
        app.error = Some(Missing::Failed);
        assert_eq!(frame(&mut app), None);
        app.details.as_mut().unwrap().receive(&[Window::MAIN]);
        assert!(app.details.as_ref().unwrap().target.is_none());
    }

    #[test]
    fn signed_change_uses_sample_time_not_redraw_time() {
        let app = fixture();
        let mut s = app.snapshot.as_ref().unwrap().system_only();
        let mut p = app.snapshot.as_ref().unwrap().rows[0].clone();
        let mut observation = MemoryChange::default();
        let dt = Duration::from_millis(500);
        p.memory = Ok(1 << 20);
        assert_eq!(observation.observe(&s, Some(&p)), None);
        s.generation += 1;
        s.elapsed = Some(dt);
        p.at += dt;
        p.memory = Ok(2 << 20);
        for _ in 0..3 {
            let change = observation.observe(&s, Some(&p));
            assert_eq!(change, Some((dt, 1 << 20)));
            assert!(observation.label(change, false).contains("+1.0 MiB"));
        }
        s.generation += 1;
        p.at += dt;
        p.memory = Ok(0);
        let change = observation.observe(&s, Some(&p));
        assert_eq!(change, Some((dt * 2, -1_048_576)));
        assert!(observation.label(change, false).contains("−1.0 MiB"));
    }

    #[test]
    fn no_net_change_across_missing_samples_or_reused_pids() {
        let app = fixture();
        let mut s = app.snapshot.as_ref().unwrap().system_only();
        let mut p = app.snapshot.as_ref().unwrap().rows[0].clone();
        let mut observation = MemoryChange::default();
        let dt = Duration::from_secs(1);
        s.elapsed = Some(dt);
        for step in 0..9 {
            p.at += dt;
            s.generation += 1;
            match step {
                1 => s.generation += 1,
                2 => p.key.start = Start::Mach(8123412),
                3 => p.memory = Err(Missing::Denied),
                4 => p.memory = Ok(100),
                5 => s.elapsed = None,
                6 => {
                    s.elapsed = Some(dt);
                    assert_eq!(observation.observe(&s, None), None);
                }
                7 => p.key.start = Start::Temporary(1),
                8 => p.key.start = Start::Mach(8123412),
                _ => {}
            }
            assert_eq!(observation.observe(&s, Some(&p)), None, "step {step}");
        }
    }
}
