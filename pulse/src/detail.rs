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
    commands: [Field<CommandLine>; 2],
}
impl Launch {
    fn unavailable(reason: Missing) -> Self {
        Self {
            path: Err(reason),
            commands: [Err(reason), Err(reason)],
        }
    }
    fn read((_, key, parent): Job) -> Self {
        let path = pulse_macos::path(key);
        let command = pulse_macos::arguments(key).map(CommandLine::new);
        let parent_command = match (&command, parent) {
            (Ok(_), Some(parent)) => pulse_macos::arguments(parent).map(CommandLine::new),
            (Err(e), _) => Err(*e),
            (_, None) => Err(Missing::Unsupported),
        };
        Self {
            path,
            commands: [command, parent_command],
        }
    }
}
pub const SIZE: (f32, f32) = (586., 468.);
pub fn window() -> Window {
    Window::named("process-inspector")
}

fn options() -> Options {
    Options::new("进程信息")
        .size(SIZE.0, SIZE.1)
        .min_size(SIZE.0, SIZE.1)
        .resizable(true)
        .parent(Window::MAIN)
        .centered()
}

pub struct State<'a> {
    pub uid: u32,
    pub users: &'a crate::users::Users,
    pub stale: bool,
    pub can_stop: bool,
}
pub struct Details {
    tx: SyncSender<Job>,
    rx: Receiver<(Job, Launch)>,
    id: u64,
    target: Option<Process>,
    parent: Option<ProcessKey>,
    launch: Launch,
    revealed: [bool; 2],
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
            parent: None,
            launch: Launch::unavailable(Missing::Baseline),
            revealed: [false; 2],
            copied: None,
            #[cfg(any(test, feature = "lifecycle-test"))]
            sample: false,
        }
    }
    pub fn receive(&mut self, windows: &[Window]) {
        if self.target.is_some() && !windows.contains(&window()) {
            self.target = None;
            self.parent = None;
            self.launch = Launch::unavailable(Missing::Baseline);
            self.revealed = [false; 2];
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
            let line = |args: &[&str]| {
                CommandLine::new(args.iter().map(|s| s.as_bytes().to_vec()).collect())
            };
            return Launch {
                path: Ok(format!("/opt/example/bin/{name}")),
                commands: [
                    Ok(line(&[
                        name,
                        "/opt/example/Local Tools/worker.js",
                        "--stdio",
                        "--api-key=demo-only",
                    ])),
                    self.parent
                        .map(|_| line(&["node", "launcher.js", "--port=1234"]))
                        .ok_or(Missing::Unsupported),
                ],
            };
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
        self.parent = parent;
        self.launch = self.request(p);
        self.revealed = [false; 2];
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
            users,
            stale,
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
                self.id += 1;
                self.launch = Launch::unavailable(Missing::Changed);
                self.revealed = [false; 2];
                self.copied = None;
            }
            old.clone_from(p);
        }
        let p = &*old;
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
        if current.is_none() {
            self.launch.commands = [Err(Missing::Gone), Err(Missing::Gone)];
        } else if p.uid != Ok(uid) {
            self.launch.commands = [Err(Missing::Denied), Err(Missing::Denied)];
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
            ui.row()
                .w_fill()
                .h(66)
                .items_center()
                .gap(0)
                .children(|ui| {
                    for (col, label) in [
                        (Column::Cpu, "CPU 占用"),
                        (Column::Memory, "内存"),
                        (Column::Threads, "线程数"),
                    ] {
                        if col != Column::Cpu {
                            ui.row().h(36).w(1).children(|ui| ui.vertical_separator());
                        }
                        ui.column().w_fill().items_center().gap(4).children(|ui| {
                            {
                                let caption = ui.text(label).muted().text_size(12);
                                if col == Column::Memory {
                                    caption.tooltip(
                                        "物理内存占用 · phys_footprint，与列表的内存列一致",
                                    );
                                }
                            }
                            ui.text(value(col))
                                .tabular_nums(true)
                                .text_size(18)
                                .font_medium()
                                .selectable();
                        });
                    }
                });
            ui.separator();
            ui.column().w_fill().py(8).gap(0).children(|ui| {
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
            ui.row()
                .w_fill()
                .h(64)
                .gap(8)
                .items_center()
                .children(|ui| {
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text("可执行文件路径").muted().text_size(12);
                        let path = self.launch.path.as_deref().unwrap_or_else(|e| e.label());
                        ui.text(path)
                            .w_fill()
                            .text_size(13)
                            .line_clamp(2)
                            .selectable()
                            .tooltip(path);
                    });
                    copy(ui, "复制路径", self.launch.path.as_deref().ok());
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
