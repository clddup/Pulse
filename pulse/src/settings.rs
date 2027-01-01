//! The panel edits the same preferences used by the sampler and menu bar.
//! Consent is still decided by an AppKit sheet, never by a local switch value.
use super::*;
use cpui::{Color, IconSource, Window};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Panel {
    pub(super) pending: bool,
    pub(super) copied: Option<(&'static str, Instant)>,
}

pub(super) fn window() -> Window {
    Window::named("pulse-settings")
}

const ROW: f32 = 44.;
fn height(access: bool) -> f32 {
    // Three section headers, five standard rows, two separators and outer spacing.
    3. * (22. + 8.) + 5. * ROW + 2. + 80. + if access { 3. * (ROW + 1.) } else { 0. }
}
pub(super) fn options(access: bool) -> Options {
    window_options("Pulse 设置")
        .size(460, height(access))
        .resizable(false)
        .parent(Window::MAIN)
        .centered()
}

fn section(
    ui: &mut Ui,
    label: &str,
    tint: u32,
    name: &'static std::ffi::CStr,
    fallback: IconName,
    body: impl FnOnce(&mut Ui),
) {
    ui.column().w_fill().gap(8).children(|ui| {
        ui.row().items_center().gap(8).children(|ui| {
            ui.row()
                .w(22)
                .h(22)
                .items_center()
                .justify_center()
                .rounded_sm()
                .bg(Color::hex(tint))
                .children(
                    |ui| match style::symbol(ui, name, [255; 3], fallback, 16.) {
                        IconSource::Bitmap(b) => {
                            ui.image(&b).size(16, 16);
                        }
                        _ => {
                            ui.icon(fallback).size(16).text_color(Color::hex(0xffffff));
                        }
                    },
                );
            ui.text(label).text_size(14).font_semibold();
        });
        let surface = ui.theme().surface;
        ui.column()
            .w_fill()
            .bg(surface)
            .shadow_sm()
            .rounded_lg()
            .px(14)
            .gap(0)
            .children(body);
    });
}

fn row(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.row()
        .w_fill()
        .h(ROW)
        .gap(8)
        .items_center()
        .children(|ui| {
            ui.text(label);
            ui.spacer();
            control(ui);
        });
}

impl Pulse {
    pub(super) fn settings_ui(&mut self, ui: &mut Ui) {
        let access = self.mcp.is_some();
        // Resize once per grant change, never repeatedly fight screen limits.
        if ui.local_mut(
            "access",
            || access,
            |old| std::mem::replace(old, access) != access,
        ) {
            ui.set_window_size(460, height(access));
        }
        let mut t = ui.theme();
        let dark = t.is_dark();
        t.surface = Color::hex(if dark { 0x353537 } else { 0xffffff });
        t.border = t.surface.mix(t.foreground, 0.12);
        t.font_size_sm = 13.;
        t.control_height_sm = 28.;
        t.radius_sm = 6.;
        t.shadow = Color::hex(0).alpha(0.09);
        t.switch_thumb_off = Color::hex(0xffffff);
        t.accent_foreground = t.switch_thumb_off;
        t.border_strong = Color::hex(if dark { 0x717177 } else { 0xb9bac0 });
        ui.with_theme(t, |ui| {
            ui.column().fill().px(22).py(20).gap(20).children(|ui| {
                section(
                    ui,
                    "通用",
                    0x687587,
                    c"slider.horizontal.3",
                    IconName::Settings,
                    |ui| self.general_settings(ui),
                );
                section(
                    ui,
                    "采样频率",
                    0x1479ed,
                    c"waveform.path.ecg",
                    IconName::Clock,
                    |ui| self.sampling_settings(ui),
                );
                section(
                    ui,
                    "AI 访问",
                    0x8055db,
                    c"sparkles",
                    IconName::Star,
                    |ui| self.access_settings(ui),
                );
            });
        });
        if ui.key_pressed(Key::Escape) {
            ui.close_window();
        }
    }

    fn general_settings(&mut self, ui: &mut Ui) {
        row(ui, "外观", |ui| {
            let mut theme = self.prefs.theme;
            let mut tabs = style::segmented(ui.theme());
            tabs.control_height = 30.;
            if ui.with_theme(tabs, |ui| {
                ui.segmented(&mut theme).aria_label("外观").children(|g| {
                    g.item(0, "跟随系统");
                    g.item(1, "浅色");
                    g.item(2, "深色");
                })
            }) {
                self.prefs.theme = theme;
                ui.set_appearance(self.prefs.appearance());
                self.save_preferences();
            }
        });
        ui.separator();
        row(ui, "关闭窗口后继续运行", |ui| {
            let mut enabled = self.background;
            if ui
                .switch(&mut enabled, "")
                .aria_label("关闭窗口后继续运行")
                .disabled(self.native.is_none() || self.monitor.is_none())
                .changed()
            {
                self.background = self
                    .native
                    .as_ref()
                    .is_some_and(|bar| bar.set_background(enabled));
                self.prefs.keep_running = self.background;
                self.save_preferences();
                self.status(self.snapshot.as_deref());
                ui.waker().wake();
            }
        });
    }

    fn sampling_settings(&mut self, ui: &mut Ui) {
        let mut picker = ui.theme();
        picker.surface = picker.surface.mix(picker.foreground, 0.07);
        picker.border = picker.surface;
        row(ui, "窗口打开时", |ui| {
            let mut millis = self.period().as_millis() as u64;
            if ui.with_theme(picker, |ui| {
                ui.select(
                    &mut millis,
                    &[
                        (500, "每 0.5 秒"),
                        (1000, "每 1 秒"),
                        (2000, "每 2 秒"),
                        (5000, "每 5 秒"),
                    ],
                )
                .aria_label("窗口打开时")
                .small()
                .w(114)
                .changed()
            }) {
                self.change_interval(Duration::from_millis(millis));
                ui.waker().wake();
            }
        });
        ui.separator();
        row(ui, "后台运行时", |ui| {
            let mut seconds = self.prefs.background_seconds;
            let rates = BACKGROUND_SECONDS.map(|n| (n, format!("每 {n} 秒")));
            if ui.with_theme(picker, |ui| {
                ui.select(&mut seconds, &rates)
                    .aria_label("后台运行时")
                    .small()
                    .w(114)
                    .changed()
            }) {
                self.change_background_interval(seconds);
                ui.waker().wake();
            }
        });
    }

    fn access_settings(&mut self, ui: &mut Ui) {
        row(ui, "允许 AI 客户端访问", |ui| {
            let mut enabled = self.mcp.is_some();
            if ui
                .switch(&mut enabled, "")
                .aria_label("允许 AI 客户端访问")
                .disabled(self.native.is_none() || !self.persist_prefs)
                .changed()
            {
                if enabled {
                    if let Some(bar) = &self.native {
                        bar.confirm_mcp(false);
                    }
                } else {
                    self.set_mcp(false);
                    ui.waker().wake();
                }
            }
        });

        let Some(bar) = self.native.as_ref().filter(|_| self.mcp.is_some()) else {
            return;
        };
        ui.separator();
        row(ui, "访问状态", |ui| {
            ui.text(if self.paused {
                "已暂停采样"
            } else {
                "正常"
            })
            .muted();
        });
        ui.separator();
        row(ui, "最近访问", |ui| {
            let recent = bar.recent_query();
            ui.text(recent.as_deref().unwrap_or("尚无查询"))
                .muted()
                .truncate()
                .tooltip("客户端名称由对方提供，仅供参考。只记录本次开启后的最近一次查询。");
        });
        ui.separator();
        let now = Instant::now();
        let note = match self.settings.copied {
            Some((msg, deadline)) if deadline > now => {
                ui.request_repaint_after(deadline - now);
                msg
            }
            _ => "客户端配置",
        };
        row(ui, note, |ui| {
            for (prompt, title, hint) in [
                (false, "复制 JSON", "手动配置 MCP 客户端时使用"),
                (
                    true,
                    "复制指令",
                    "粘贴到 AI 客户端的对话框，让 AI 配置并验证连接",
                ),
            ] {
                if ui.button(title).small().tooltip(hint).clicked() {
                    self.settings.copied =
                        Some((bar.copy_setup(prompt), now + Duration::from_secs(3)));
                    ui.request_repaint();
                }
            }
        });
    }
}
