use super::*;
use pulse_macos::toolbar::Action;
use std::ffi::CStr;

impl Pulse {
    fn menu_actions(&mut self, ui: &mut Ui) -> (bool, bool) {
        let (mut find, mut open) = (false, false);
        while let Some(event) = self.native.as_ref().and_then(Toolbar::next_action) {
            match event {
                Action::Page(page) => self.switch_page(page),
                Action::Find => find = true,
                Action::ToggleApps => self.toggle_apps(),
                Action::FindCommand => {
                    self.query = "cmd:".into();
                    self.reset_scroll = true;
                    find = true;
                }
                Action::Info => open = true,
                Action::RowStop => {
                    if let Some(key) = self.take_row_target() {
                        self.ask_exit(key, false);
                    }
                }
                Action::ExitDecision(id, confirmed) => self.decide_exit(id, confirmed),
                Action::RowInfo => open |= self.take_row_target().is_some(),
                Action::RowCopyPid => {
                    if let Some(key) = self.take_row_target() {
                        ui.copy_text(key.pid);
                    }
                }
                Action::RowCancel => self.row_target = None,
                Action::ToggleTree => self.toggle_tree(),
                Action::Pause => {
                    self.paused = !self.paused;
                    self.schedule();
                }
                Action::Mine(mine) => {
                    self.mine = mine;
                    self.reset_scroll = true;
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
                    if self.prefs.apps {
                        self.toggle_apps();
                    }
                    *self.prefs.layout_mut() = prefs::Layout::new(self.prefs.page);
                }
            }
        }

        // With a system menu, AppKit consumes its own key equivalents.
        if self.native.is_none() {
            if ui.shortcut_pressed(Shortcut::command('3')) {
                self.toggle_tree();
            }
            if ui.shortcut_pressed(Shortcut::command('9')) {
                self.toggle_apps();
            }
            find |= ui.shortcut_pressed(Shortcut::command('f'));
            open |= ui.shortcut_pressed(Shortcut::command('i'));
            if ui.shortcut_pressed(Shortcut::command(',')) {
                ui.open_window(settings::window(), settings::options(self.mcp.is_some()));
            }
        }

        (find, open)
    }

    pub(super) fn controls(&mut self, ui: &mut Ui) -> (bool, bool) {
        let (find, mut open) = self.menu_actions(ui);
        let insets = ui.title_bar_insets();
        let left = (insets.left + 10.).max(16.);
        let right = insets.right.max(16.);
        let mut chrome = ui.theme().with_radius(10);
        chrome.control_height = 30.;
        chrome.secondary = chrome.surface.mix(chrome.foreground, 0.065);
        chrome.secondary_foreground = chrome.foreground;
        let focus = ui.with_theme(chrome, |ui| {
            ui.row()
                .w_fill()
                .h(insets.height.max(42.))
                .items_center()
                .drag_window()
                .bg(chrome.surface)
                .gap(0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .pl(left)
                        .gap(8)
                        .items_center()
                        .children(|ui| {
                            self.view_controls(ui);
                        });
                    self.page_tabs(ui);
                    ui.row()
                        .w_fill()
                        .pr(right)
                        .justify_end()
                        .items_center()
                        .gap(12)
                        .children(|ui| {
                            open |= self.process_controls(ui);
                            self.search(ui, find)
                        })
                })
        });
        ui.separator();
        (focus, open)
    }

    fn view_controls(&mut self, ui: &mut Ui) {
        let (width, height) = ui.window_size();
        let chevron = glyph(ui, c"chevron.down", IconName::ChevronDown);
        let scope = ui
            .button(if self.mine {
                "我的进程"
            } else {
                "所有进程"
            })
            .variant(cpui::ButtonVariant::Secondary)
            .icon_end(chevron)
            .tooltip("进程范围、应用分组、命令搜索与显示列")
            .response();
        if scope.clicked() {
            if let Some(bar) = &self.native {
                let r = scope.rect();
                bar.options_menu(r.x / width.max(1.), (r.y + r.h + 4.) / height.max(1.));
            } else {
                self.mine = !self.mine;
                self.reset_scroll = true;
            }
        }
        group(ui, |ui| {
            let (label, name, icon) = if self.prefs.tree {
                ("切换到进程列表", c"list.bullet", IconName::List)
            } else {
                ("切换到进程树", c"list.bullet.indent", IconName::ListTree)
            };
            if tool(ui, label, name, icon, true) {
                self.toggle_tree();
            }
            let (label, name, icon) = if self.paused {
                ("继续刷新", c"play.circle", IconName::Play)
            } else {
                ("暂停刷新", c"pause.circle", IconName::Pause)
            };
            if tool(ui, label, name, icon, true) {
                self.paused = !self.paused;
                self.schedule();
            }
        });
    }

    fn page_tabs(&mut self, ui: &mut Ui) {
        let mut page = self.prefs.page;
        let mut tabs = style::segmented(ui.theme()).with_radius(16);
        tabs.font_size = 14.;
        tabs.radius_sm = 13.;
        tabs.control_height = 32.;
        ui.column().w(278).children(|ui| {
            ui.with_theme(tabs, |ui| {
                ui.segmented(&mut page)
                    .w_fill()
                    .aria_label("资源视图")
                    .children(|g| {
                        for p in Page::ALL {
                            g.item(p, p.title());
                        }
                    })
            })
        });
        self.switch_page(page);
    }

    fn process_controls(&mut self, ui: &mut Ui) -> bool {
        let mut open = false;
        group(ui, |ui| {
            let selected = self.view.selected;
            if tool(
                ui,
                "退出进程…",
                c"xmark.octagon",
                IconName::MinusCircle,
                selected.is_some_and(|k| self.can_stop(k)),
            ) && let Some(key) = selected
            {
                self.ask_exit(key, false);
            }
            open |= tool(
                ui,
                "进程信息 (⌘I)",
                c"info.circle",
                IconName::Info,
                selected.is_some(),
            );
        });

        open
    }

    fn search(&mut self, ui: &mut Ui, find: bool) -> bool {
        // CPUI claims navigation keys while editing, so capture the raw
        // key here and consume it only when the field actually has focus.
        let down = ui.input().keys.contains(&Key::Down);
        let mut field = ui.theme();
        field.surface = field.secondary;
        field.border = field.surface;
        let search = style::symbol(
            ui,
            c"magnifyingglass",
            if field.is_dark() { [190; 3] } else { [100; 3] },
            IconName::Search,
        );
        let width = (ui.window_size().0 * 0.5 - 270.).clamp(160., 188.);
        let input = ui.with_theme(field, |ui| {
            ui.text_input(&mut self.query)
                .w(width)
                .placeholder("进程名称或 PID")
                .aria_label("查找进程")
                .icon(search)
                .clearable()
                .response()
        });
        ui.tooltip(
            &input,
            "名称或 PID · 输入 cmd:关键词 搜索当前用户的启动命令",
        );
        if find {
            ui.focus(&input);
            let start = if self.query == "cmd:" { 4 } else { 0 };
            ui.select_text(&input, start..self.query.len());
        }
        if input.changed() {
            self.apps.reset_search();
            self.reset_scroll = true;
        }
        // Down belongs to the field until the IME commits its marked text.
        let results =
            ui.input().preedit.is_empty() && (input.submitted() || (input.focused() && down));
        if results {
            ui.take_key(Key::Down);
            ui.take_key(Key::Enter);
        }
        results
    }
}

fn group(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    ui.row().items_center().px(2).gap(5).children(|ui| {
        let mut icons = ui.theme();
        icons.font_size = 18.;
        ui.with_theme(icons, f);
    });
}

fn glyph(ui: &mut Ui, name: &'static CStr, fallback: IconName) -> cpui::IconSource {
    let rgb = if ui.theme().is_dark() {
        [240; 3]
    } else {
        [40; 3]
    };
    style::symbol(ui, name, rgb, fallback)
}

fn tool(ui: &mut Ui, label: &str, name: &'static CStr, fallback: IconName, enabled: bool) -> bool {
    let icon = glyph(ui, name, fallback);
    ui.button(label)
        .ghost()
        .icon(icon)
        .icon_only()
        .tooltip(label)
        .disabled(!enabled)
        .clicked()
}
