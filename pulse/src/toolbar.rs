use super::*;
use pulse_macos::toolbar::Action;
use std::ffi::CStr;

impl Pulse {
    fn menu_actions(&mut self, ui: &mut Ui) -> (bool, bool) {
        let (mut find, mut open) = (false, false);
        while let Some(event) = self.native.as_ref().and_then(Toolbar::next_action) {
            match event {
                Action::Connections => self.show_connections(),
                Action::Connection(action) => {
                    if let Some(value) = self.connection_action(action) {
                        ui.copy_text(value);
                    }
                }
                Action::FindCommand | Action::Column(_) | Action::Reset
                    if self.connections.is_some() =>
                {
                    continue;
                }
                Action::Page(page) => self.switch_page(page),
                Action::Find => find = true,
                Action::ShowList => self.show_list(),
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
                Action::RowCancel => {
                    self.row_target = None;
                    if let Some(panel) = &mut self.connections {
                        panel.menu_target = None;
                    }
                }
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
                    self.show_list();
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
                        .gap(8)
                        .children(|ui| {
                            open |= self.process_controls(ui);
                            ui.key(self.connections.is_some(), |ui| self.search(ui, find))
                        })
                })
        });
        ui.separator();
        (focus, open)
    }

    pub(super) fn view_label(&self) -> &'static str {
        let labels = match self.view_flags() {
            (_, true) => ["所有进程 · 按应用", "我的进程 · 按应用"],
            (true, _) if self.connections.is_some() => ["所有进程 · 按进程", "我的进程 · 按进程"],
            (true, _) => ["所有进程 · 进程树", "我的进程 · 进程树"],
            _ => ["所有进程 · 列表", "我的进程 · 列表"],
        };
        labels[self.mine as usize]
    }

    fn view_controls(&mut self, ui: &mut Ui) {
        let (width, height) = ui.window_size();
        let chevron = glyph(ui, c"chevron.down", IconName::ChevronDown);
        let scope = ui
            .button(self.view_label())
            .variant(cpui::ButtonVariant::Secondary)
            .icon_end(chevron)
            .tooltip("进程范围与显示方式")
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
    }

    fn page_tabs(&mut self, ui: &mut Ui) {
        let mut page = self.connections.is_none().then_some(self.prefs.page);
        let mut tabs = style::segmented(ui.theme()).with_radius(16);
        tabs.font_size = 14.;
        tabs.radius_sm = 13.;
        tabs.control_height = 32.;
        let width = tabs_width(ui.window_size().0);
        ui.column().w(width).children(|ui| {
            ui.with_theme(tabs, |ui| {
                ui.segmented(&mut page)
                    .w_fill()
                    .aria_label("资源视图")
                    .children(|g| {
                        for p in Page::ALL {
                            g.item(Some(p), p.title());
                        }
                        g.item(None, "连接");
                    })
            })
        });
        match page {
            Some(p) => self.switch_page(p),
            None => self.show_connections(),
        }
    }

    fn process_controls(&mut self, ui: &mut Ui) -> bool {
        let mut open = false;
        if let Some(panel) = &mut self.connections {
            let (label, icon) = if panel.listeners() {
                ("显示所有连接", c"line.3.horizontal.decrease.circle.fill")
            } else {
                ("仅显示 TCP 监听端口", c"line.3.horizontal.decrease.circle")
            };
            if tool(ui, label, icon, IconName::List, true) {
                panel.toggle_listeners();
            }
        }
        group(ui, |ui| {
            let (label, name, icon) = if self.paused {
                ("继续刷新", c"play.circle", IconName::Play)
            } else {
                ("暂停刷新", c"pause.circle", IconName::Pause)
            };
            if tool(ui, label, name, icon, true) {
                self.paused = !self.paused;
                self.schedule();
            }
            let selected = self.active_key();
            if let Some(panel) = &self.connections {
                if tool(
                    ui,
                    "复制本地和远程地址",
                    c"doc.on.doc",
                    IconName::Copy,
                    panel.selected.is_some(),
                ) && let Some(socket) = panel.selected
                {
                    ui.copy_text(connections::endpoints(socket));
                }
            } else if tool(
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
        let search = |ui: &mut Ui| {
            control_symbol(
                ui,
                c"magnifyingglass",
                if field.is_dark() { [190; 3] } else { [100; 3] },
                IconName::Search,
            )
        };
        let connections = self.connections.is_some();
        // The two side rails share the space left by the centered page tabs.
        let window = ui.window_size().0;
        let rail = (window - tabs_width(window)) * 0.5;
        let width = (rail - if connections { 168. } else { 130. }).clamp(107., 188.);
        let mut mode_picked = false;
        let query = self
            .connections
            .as_mut()
            .map_or(&mut self.query, |panel| &mut panel.query);
        let input = ui.with_theme(field, |ui| {
            if connections {
                let search = search(ui);
                return ui
                    .text_input(query)
                    .w(width)
                    .placeholder(if width < 160. {
                        "端口或进程"
                    } else {
                        "端口、地址或进程"
                    })
                    .aria_label("查找连接")
                    .icon(search)
                    .clearable()
                    .response();
            }
            ui.row()
                .w(width)
                .items_center()
                .gap(0)
                .bg(field.surface)
                .rounded(10)
                .children(|ui| {
                    let mut trigger = field;
                    trigger.spacing = 0.;
                    trigger.font_size = 11.;
                    let button = ui.with_theme(trigger, |ui| {
                        let search = search(ui);
                        ui.button("")
                            .ghost()
                            .w(36.)
                            .icon(search)
                            .icon_end(IconName::ChevronDown)
                            .tooltip("搜索方式")
                            .response()
                    });
                    let command = index::needle(query);
                    let project = index::project(query);
                    let current = if project.is_some() {
                        "cwd:"
                    } else if command.is_some() {
                        "cmd:"
                    } else {
                        ""
                    };
                    let choice = ui.dropdown_menu(&button).children(|ui| {
                        // CPUI checked items are multi-select and keep the popup open.
                        let mut picked = None;
                        for (mode, label) in [
                            ("", "进程名称或 PID"),
                            ("cmd:", "启动命令"),
                            ("cwd:", "项目工作目录"),
                        ] {
                            let item = ui.menu_item(label);
                            let item = if mode == current {
                                item.icon(IconName::Check)
                            } else {
                                item
                            };
                            if item.clicked() {
                                picked = Some(mode);
                            }
                        }
                        picked
                    });
                    self.menu |= choice.is_some();
                    if let Some(prefix) = choice.flatten() {
                        mode_picked = true;
                        let term = project.or(command).unwrap_or(query);
                        *query = format!("{prefix}{term}");
                    }
                    ui.text_input(query)
                        .w(width - 36.)
                        .placeholder(if width < 165. {
                            "名称或 PID"
                        } else {
                            "进程名称或 PID"
                        })
                        .aria_label("查找进程")
                        .clearable()
                        .response()
                })
        });
        ui.tooltip(
            &input,
            if connections {
                "端口或 PID 精确匹配，也可搜索地址、进程名称、协议或状态"
            } else {
                "名称或 PID · cmd:关键词 搜索启动命令 · cwd:/绝对路径 匹配当前工作目录及子目录"
            },
        );
        if find || mode_picked {
            ui.focus(&input);
            let start = if !connections
                && (query == "cmd:"
                    || query == "cwd:"
                    || (mode_picked && (query.starts_with("cmd:") || query.starts_with("cwd:"))))
            {
                4
            } else {
                0
            };
            ui.select_text(&input, start..query.len());
        }
        if (input.changed() || mode_picked) && !connections {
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

fn tabs_width(window: f32) -> f32 {
    (window - 550.).clamp(310., 334.)
}

fn group(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    ui.row().items_center().gap(3).children(|ui| {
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
    control_symbol(ui, name, rgb, fallback)
}

fn control_symbol(
    ui: &mut Ui,
    name: &'static CStr,
    rgb: [u8; 3],
    fallback: IconName,
) -> cpui::IconSource {
    // CPUI's default button and text input both use a font-size + 2 pt icon slot.
    style::symbol(ui, name, rgb, fallback, ui.theme().font_size + 2.)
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
