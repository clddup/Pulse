use crate::{amount, bytes, display, power, rate, sample_clock};
use cpui::{Color, FillRule, Path, Sizing, Ui};
use pulse_core::*;
use pulse_macos::toolbar::{Plot, PlotPoint, Toolbar};
use std::{
    collections::VecDeque,
    time::{Duration, Instant, SystemTime},
};

pub const HEIGHT: f32 = 100.;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Frame<'a> {
    bar: Option<&'a Toolbar>,
    elapsed: f32,
    horizon: f32,
}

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
    begin: Option<Instant>,
    frozen: Duration,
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
        self.begin = Some(s.begin);
        while self.points.back().is_some_and(|p| p.wall > s.wall) {
            self.points.pop_back();
        }
        // Keep one point left of the viewport to clip the crossing segment
        // instead of losing its visible part all at once on each tick.
        while self
            .points
            .front()
            .is_some_and(|p| s.wall.duration_since(p.wall).unwrap_or_default() >= WINDOW)
        {
            if self.points.get(1).is_some_and(|p| {
                p.join && s.wall.duration_since(p.wall).unwrap_or_default() < WINDOW
            }) {
                break;
            }
            self.points.pop_front();
        }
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
    pub fn interrupt(&mut self, period: Duration) {
        if let Some(begin) = self.begin.take() {
            self.frozen = begin.elapsed().min(2 * self.interval.max(period));
        }
        self.last = 0;
    }
    fn timing(&self, now: Instant, period: Duration) -> (f32, f32) {
        let Some(begin) = self.begin else {
            return (self.frozen.as_secs_f32(), 0.);
        };
        // Speeding up must not rewind the plot before the first faster tick.
        let horizon = 2 * period.max(self.interval);
        (
            now.saturating_duration_since(begin)
                .min(horizon)
                .as_secs_f32(),
            horizon.as_secs_f32(),
        )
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
    pub fn draw(
        &self,
        ui: &mut Ui,
        s: Option<&Snapshot>,
        page: Page,
        bar: Option<&Toolbar>,
        period: Duration,
    ) {
        // Use one monotonic clock for both plots. Time spent sampling or
        // waiting for the main thread is already part of the displacement.
        let (elapsed, horizon) = self.timing(Instant::now(), period);
        let frame = Frame {
            bar,
            elapsed,
            horizon,
        };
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
                        frame,
                        i,
                        if disk {
                            Color::hex(0xd98423)
                        } else {
                            Color::hex(0x139772)
                        },
                        &latest(i),
                    );
                    ui.vertical_separator();
                    self.plot(ui, frame, i + 1, colors[0], &latest(i + 1));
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
                    frame,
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
    fn plot(&self, ui: &mut Ui, frame: Frame, i: usize, color: Color, reading: &str) {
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
            self.chart(ui, frame, i, color, title, reading);
        });
    }
    fn chart(&self, ui: &mut Ui, frame: Frame, i: usize, color: Color, title: &str, label: &str) {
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
        let (width, height) = ui.window_size();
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
                let response = p.response();
                let rect = response.rect();
                let speed = (w - 2.) / WINDOW.as_secs_f32();
                let mut points = Vec::with_capacity(self.points.len());
                let mut valid = false;
                for point in &self.points {
                    let Some(val) = point.value[i] else {
                        valid = false;
                        continue;
                    };
                    let age = last
                        .wall
                        .duration_since(point.wall)
                        .unwrap_or_default()
                        .as_secs_f32();
                    let x = w - 1. - age * speed;
                    let y = 1. + (h - 2.) * (1. - (val / peak).clamp(0., 1.));
                    points.push(PlotPoint {
                        x,
                        y,
                        join: (valid && point.join).into(),
                    });
                    valid = true;
                }
                let cursor_at = |shift| {
                    pointer
                        .filter(|_| response.hovered())
                        .and_then(|(mx, _)| nearest(&points, mx - rect.x, shift, (w / 20.).max(6.)))
                };
                let mut cursor = cursor_at(speed * frame.elapsed);
                let native = frame.bar.is_some_and(|bar| {
                    bar.plot(
                        &Plot {
                            generation: self.last,
                            series: i as i32,
                            bounds: [rect.x / width, rect.y / height, w / width, h / height],
                            rgb: [color.r, color.g, color.b],
                            peak,
                            elapsed: frame.elapsed,
                            horizon: frame.horizon,
                            speed,
                            cursor: cursor.map_or(-1, |j| j as i32),
                        },
                        &points,
                    )
                });
                if !native {
                    cursor = cursor_at(0.);
                }
                if let Some(index) = cursor
                    && let Some(point) = self
                        .points
                        .iter()
                        .filter(|p| p.value[i].is_some())
                        .nth(index)
                {
                    hover = Some(format!(
                        "{}   {}",
                        sample_clock(point.wall, self.interval),
                        point.label[i]
                    ));
                }
                if native {
                    return;
                }
                for run in points.chunk_by(|_, b| b.join != 0) {
                    draw_run(p, run, h, color);
                }
                if let Some(index) = cursor {
                    let PlotPoint { x, y, .. } = points[index];
                    p.line((x, 0.), (x, h), 1., color.alpha(0.6));
                    p.circle((x, y), 3., 4., color.alpha(0.20));
                    p.circle((x, y), 1.5, 3., color);
                }
            });
        ui.tooltip(&response, hover.as_deref().unwrap_or("过去 60 秒"));
    }
}

fn nearest(points: &[PlotPoint], mouse: f32, shift: f32, radius: f32) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .filter(|(_, p)| p.x >= shift)
        .map(|(i, p)| (i, (mouse - (p.x - shift)).abs()))
        .filter(|(_, distance)| *distance <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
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

fn draw_run(p: &mut cpui::Painter, run: &[PlotPoint], h: f32, c: Color) {
    use cpui::{ColorStop, GradientShape, Rect, StrokeStyle};
    let Some(&PlotPoint { x: x0, y: y0, .. }) = run.first() else {
        return;
    };
    if run.len() == 1 {
        p.circle((x0, y0), 1., 2., c);
        return;
    }
    let mut path = Path::new();
    path.move_to(x0, y0);
    for point in &run[1..] {
        path.line_to(point.x, point.y);
    }
    let end = run.last().unwrap().x;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_uses_sample_age_and_stops_at_pause_or_timeout() {
        let now = Instant::now();
        let half = Duration::from_millis(500);
        let mut history = History {
            begin: Some(now),
            interval: half,
            ..History::default()
        };
        for ms in [0, 125, 250, 375, 500, 750, 1000, 5000] {
            let (offset, limit) = history.timing(now + Duration::from_millis(ms), half);
            assert_eq!(offset, ms.min(1000) as f32 / 1000.);
            assert_eq!(limit, 1.);
        }
        history.interval = Duration::from_secs(5);
        let later = now + Duration::from_secs(4);
        assert_eq!(history.timing(later, half).0, 4.);
        history.interrupt(half);
        let paused = history.timing(now, half);
        assert_eq!(paused.1, 0.);
        history.interrupt(half);
        assert_eq!(history.timing(later, half), paused);
    }

    #[test]
    fn hover_tracks_measured_points_not_the_trailing_line_or_clipped_points() {
        let points = [1., 11., 21.].map(|x| PlotPoint { x, y: 10., join: 1 });
        assert_eq!(nearest(&points, 11., 0., 6.), Some(1));
        assert_eq!(nearest(&points, 11., 10., 6.), Some(2));
        assert_eq!(nearest(&points, 0., 2., 6.), None);
        assert_eq!(nearest(&points, 21., 10., 6.), None);
    }
}
