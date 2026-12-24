use crate::{amount, bytes, display, power, rate, sample_clock};
use cpui::{Color, FillRule, Path, Sizing, Ui};
use pulse_core::*;
pub const HEIGHT: f32 = 100.;
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};
struct Point {
    wall: SystemTime,
    value: [Option<f32>; 7],
    label: [String; 7],
    join: bool,
}
#[derive(Default)]
pub struct History {
    points: VecDeque<Point>,
    last: u64,
    interval: Duration,
}
impl History {
    #[cfg(any(test, feature = "lifecycle-test"))]
    pub fn push(&mut self, s: &Snapshot, period: Duration) {
        self.push_sample(TrendSample::new(s, period, period));
    }
    pub fn push_sample(&mut self, s: TrendSample) {
        let used = s.used;
        let ratio = used
            .ok()
            .zip(s.total.ok())
            .filter(|(_, t)| *t > 0)
            .map(|(v, t)| v as f32 / t as f32);
        let join = self.last != 0
            && self.last + 1 == s.generation
            && self.points.back().is_some_and(|p| {
                s.wall
                    .duration_since(p.wall)
                    .is_ok_and(|dt| dt <= s.baseline_period.max(self.interval).mul_f32(1.6))
            });
        self.interval = s.period;
        self.last = s.generation;
        self.points.retain(|p| {
            s.wall
                .duration_since(p.wall)
                .is_ok_and(|dt| dt < Duration::from_secs(60))
        });
        if self.points.len() >= TREND_CAPACITY {
            self.points.pop_front();
        }
        let [read, write] = s.disk;
        let [down, up] = s.network;
        let mw = s.power_mw;
        self.points.push_back(Point {
            wall: s.wall,
            join,
            value: [
                s.cpu.ok().map(|c| c.busy() as f32 / 100.),
                ratio,
                read.ok().map(|v| v as f32),
                write.ok().map(|v| v as f32),
                down.ok().map(|v| v as f32),
                up.ok().map(|v| v as f32),
                mw.map(|v| v as f32),
            ],
            label: [
                display(s.cpu, |c| format!("{:.1}%", c.busy())),
                display(used, bytes),
                display(read, rate),
                display(write, rate),
                display(down, rate),
                display(up, rate),
                mw.map_or_else(|| "—".into(), power),
            ],
        });
    }
    pub fn interrupt(&mut self) {
        self.last = 0
    }
    pub fn seed<'a>(&self, snapshot: Option<&'a Snapshot>) -> Option<(&'a Snapshot, Duration)> {
        snapshot
            .filter(|s| self.last != 0 && self.last == s.generation)
            .map(|s| (s, self.interval))
    }
    pub fn background(&mut self, period: Duration) {
        // A reopen or another rate change can precede the first new sample.
        self.interval = self.interval.max(period);
    }
    #[cfg(any(test, feature = "lifecycle-test"))]
    pub fn stats(&self) -> (usize, bool) {
        (
            self.points.len(),
            self.points.back().is_some_and(|p| p.join),
        )
    }
    #[cfg(test)]
    pub fn continuous_cpu_points(&self) -> usize {
        self.points
            .iter()
            .rev()
            .take_while(|p| p.join && p.value[0].is_some())
            .count()
    }
    pub fn draw(&self, ui: &mut Ui, s: Option<&Snapshot>, page: Page) {
        let colors = crate::style::series(ui.theme());
        let cpu = s.map_or(Err(Missing::Baseline), |s| s.cpu);
        let pages = s.map_or(Err(Missing::Baseline), |s| s.pages);
        let total = s.map_or(Err(Missing::Baseline), |s| s.total);
        let percent = |v: f64| format!("{v:.1}%");
        let optional = |v: Option<usize>| v.map_or_else(|| "—".into(), |n| n.to_string());
        let latest = |i: usize| {
            self.points
                .back()
                .map_or_else(|| "采样中".into(), |p| p.label[i].clone())
        };
        let width = ui.window_size().0;
        let inset = ((width - 940.) / 2.).max(crate::style::CONTENT_INSET);
        ui.row()
            .h(HEIGHT)
            .w_fill()
            .px(inset)
            .gap(18)
            .children(|ui| {
                if matches!(page, Page::Disk | Page::Network) {
                    let disk = page == Page::Disk;
                    let i = if disk { 2 } else { 4 };
                    let totals = s
                        .map(|s| {
                            if disk {
                                s.resources.disk
                            } else {
                                s.resources.network
                            }
                        })
                        .map_or(Err(Missing::Baseline), |t| t.bytes);
                    self.plot(
                        ui,
                        i,
                        if disk {
                            Color::hex(0xd98423)
                        } else {
                            Color::hex(0x139772)
                        },
                        &latest(i),
                    );
                    ui.vertical_separator();
                    self.plot(ui, i + 1, colors[0], &latest(i + 1));
                    ui.vertical_separator();
                    ui.column().w(185).gap(6).children(|ui| {
                        ui.text(if disk {
                            "存储设备 · 计数合计"
                        } else {
                            "以太网与 Wi-Fi · en 接口"
                        })
                        .text_size(11)
                        .muted();
                        metric(
                            ui,
                            if disk { "已读取" } else { "已接收" },
                            display(totals, |v| amount(v[0])),
                        );
                        metric(
                            ui,
                            if disk { "已写入" } else { "已发送" },
                            display(totals, |v| amount(v[1])),
                        );
                    });
                    return;
                }
                ui.column().w(166).gap(6).children(|ui| match page {
                    Page::Cpu => {
                        metric(ui, "系统", display(cpu.map(|v| v.system), percent));
                        metric(ui, "用户", display(cpu.map(|v| v.user), percent));
                        metric(ui, "闲置", display(cpu.map(|v| v.idle), percent));
                    }
                    Page::Memory => {
                        metric(ui, "物理内存", display(total, bytes));
                        metric(ui, "已用内存", display(pages.and_then(Pages::used), bytes));
                        metric(
                            ui,
                            "已用交换",
                            display(s.map_or(Err(Missing::Baseline), |s| s.swap), bytes),
                        );
                    }
                    _ => {
                        let rows = s.map_or(&[][..], |s| &s.rows[..]);
                        let count = rows.iter().filter(|p| p.resources.power_mw.is_ok()).count();
                        metric(ui, "功率可读", format!("{count} / {}", rows.len()));
                        metric(ui, "采样范围", "可读进程".into());
                        metric(ui, "时间范围", "最近 60 秒".into());
                    }
                });
                ui.vertical_separator();
                let i = match page {
                    Page::Cpu => 0,
                    Page::Memory => 1,
                    _ => 6,
                };
                self.plot(
                    ui,
                    i,
                    match i {
                        0 => colors[0],
                        1 => colors[1],
                        _ => Color::hex(0x169971),
                    },
                    &latest(i),
                );
                ui.vertical_separator();
                ui.column().w(170).gap(6).children(|ui| match page {
                    Page::Cpu => {
                        metric(
                            ui,
                            "逻辑核心",
                            optional(s.and_then(|s| s.ticks.as_ref().ok().map(Vec::len))),
                        );
                        metric(
                            ui,
                            "进程",
                            optional(s.filter(|s| !s.rows.is_empty()).map(|s| s.rows.len())),
                        );
                        let threads = s
                            .map(|s| {
                                s.rows
                                    .iter()
                                    .filter_map(|p| p.threads.ok())
                                    .map(|n| n as usize)
                                    .sum::<usize>()
                            })
                            .filter(|v| *v > 0);
                        metric(ui, "线程（可读）", optional(threads));
                    }
                    Page::Memory => {
                        metric(
                            ui,
                            "联动内存",
                            display(pages.and_then(|p| p.bytes(p.wired)), bytes),
                        );
                        metric(
                            ui,
                            "已压缩",
                            display(pages.and_then(|p| p.bytes(p.compressed)), bytes),
                        );
                        metric(
                            ui,
                            "可清除",
                            display(pages.and_then(|p| p.bytes(p.purgeable)), bytes),
                        );
                    }
                    _ => {
                        if let Some(b) = s.and_then(|s| s.resources.battery) {
                            metric(ui, "供电", if b.ac { "电源适配器" } else { "电池" }.into());
                            metric(ui, "剩余电量", format!("{}%", b.percent));
                            metric(ui, "正在充电", if b.charging { "是" } else { "否" }.into());
                        } else {
                            ui.text("无可用电池信息").text_size(12).muted();
                        }
                    }
                });
            });
    }
    fn plot(&self, ui: &mut Ui, i: usize, color: Color, reading: &str) {
        let title = [
            "CPU 负载",
            "已用内存（估算）",
            "读取速度",
            "写入速度",
            "下载速度",
            "上传速度",
            "可读进程功率合计",
        ][i];
        ui.column().w_fill().gap(5).children(|ui| {
            ui.row().w_fill().gap(6).children(|ui| {
                ui.text(title)
                    .font_semibold()
                    .text_size(12)
                    .tooltip(match i {
                        0 => "整机忙碌比例，用户时间含 nice。",
                        1 => "估算已用 = (内部页 − 可清除页 + Wired + 压缩页) × 页大小。",
                        2 | 3 => "存储设备 I/O，不等于进程读写量之和。",
                        4 | 5 => "en 接口吞吐量；与进程收发量的统计范围不同。",
                        _ => "可读进程能量差分之和，不是整机功率或苹果能耗评分。",
                    });
                ui.spacer();
                ui.text(reading)
                    .tabular_nums(true)
                    .text_size(12)
                    .font_semibold();
            });
            self.chart(ui, i, color, title, reading);
        });
    }
    fn chart(&self, ui: &mut Ui, i: usize, color: Color, title: &str, label: &str) {
        let peak = if i < 2 {
            1.
        } else {
            self.points
                .iter()
                .filter_map(|p| p.value[i])
                .fold(1f32, f32::max)
                * 1.08
        };
        let pointer = ui.pointer();
        let mut hover = None;
        let response = ui
            .canvas(Sizing::FILL, 54)
            .track_pointer()
            .aria_label(format!("{} 最近 60 秒，当前 {label}", title))
            .paint(|p| {
                let (w, h) = p.size();
                if w < 12. || h < 12. {
                    return;
                }
                let ink = p.theme().muted_foreground;
                let bg = p.theme().surface;
                p.rect(cpui::Rect::new(0., 0., w, h), bg);
                for j in 0..=6 {
                    let x = 1. + (w - 2.) * j as f32 / 6.;
                    p.line((x, 0.), (x, h), 0.7, ink.alpha(0.15));
                }
                let grid = ink.alpha(0.16);
                for n in 0..=3 {
                    let y = 1. + (h - 2.) * n as f32 / 3.;
                    p.line((1., y), (w - 4., y), 0.7, grid);
                }
                let Some(last) = self.points.back() else {
                    return;
                };
                let mut nearest = f32::INFINITY;
                let response = p.response();
                let mut cursor = None;
                let mut segment = Vec::with_capacity(self.points.len());
                for point in &self.points {
                    if !point.join || point.value[i].is_none() {
                        draw_run(p, &segment, h, color);
                        segment.clear();
                    }
                    let Some(val) = point.value[i] else { continue };
                    let age = last
                        .wall
                        .duration_since(point.wall)
                        .unwrap_or_default()
                        .as_secs_f32();
                    let x = 1. + (w - 2.) * (1. - age / 60.);
                    let y = 1. + (h - 2.) * (1. - (val / peak).clamp(0., 1.));
                    if let Some((mx, _)) = pointer.filter(|_| response.hovered()) {
                        let distance = (mx - response.rect().x - x).abs();
                        if distance < nearest && distance <= (w / 20.).max(6.) {
                            nearest = distance;
                            cursor = Some((x, y));
                            hover = Some(format!(
                                "{}   {}",
                                sample_clock(point.wall, self.interval),
                                point.label[i]
                            ));
                        }
                    }
                    segment.push((x, y));
                }
                draw_run(p, &segment, h, color);
                if let Some((x, _)) = cursor {
                    p.line((x, 0.), (x, h), 1., color.alpha(0.6));
                }
                if let Some((x, y)) = cursor {
                    p.circle((x, y), 3., 4., color.alpha(0.20));
                    p.circle((x, y), 1.5, 3., color);
                }
            });
        ui.tooltip(&response, hover.as_deref().unwrap_or("过去 60 秒"));
    }
}

fn metric(ui: &mut Ui, label: &str, value: String) {
    ui.row().w_fill().children(|ui| {
        ui.text(label).text_size(12).muted();
        ui.spacer();
        ui.text(value)
            .text_size(12)
            .font_medium()
            .tabular_nums(true);
    });
}

fn draw_run(p: &mut cpui::Painter, run: &[(f32, f32)], h: f32, c: Color) {
    use cpui::{ColorStop, GradientShape, Rect, StrokeStyle};
    let Some(&(x0, y0)) = run.first() else { return };
    if run.len() == 1 {
        p.circle((x0, y0), 1., 2., c);
        return;
    }
    let mut path = Path::new();
    path.move_to(x0, y0);
    for pair in run.windows(2) {
        let (a, b) = pair[1];
        path.line_to(a, b);
    }
    let end = run.last().unwrap().0;
    p.stroke_path(&path, StrokeStyle::new(1.4), c);
    path.line_to(end, h).line_to(x0, h).close();
    p.fill_path_gradient(
        &path,
        FillRule::NonZero,
        GradientShape::Linear(180.),
        &[
            ColorStop::new(c.alpha(0.33), 0.),
            ColorStop::new(c.alpha(0.14), 1.),
        ],
        Rect::new(x0, 0., (end - x0).max(1.), h),
    );
}
