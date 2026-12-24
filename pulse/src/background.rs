//! Menu-bar mode is session-only; its sampling preference persists.
use super::*;
use cpui::Window;
use pulse_macos::toolbar::Session;

impl Pulse {
    pub(super) fn background_period(&self) -> Duration {
        Duration::from_secs(self.prefs.background_seconds)
    }

    pub(super) fn change_background_interval(&mut self, seconds: u64) {
        if seconds == self.prefs.background_seconds || !BACKGROUND_SECONDS.contains(&seconds) {
            return;
        }
        if self.idle {
            self.collect();
        }
        self.prefs.background_seconds = seconds;
        if let Some(bar) = &self.native {
            bar.set_background_interval(seconds);
        }
        if self.idle {
            self.schedule_background();
        }
        // The last window may already have closed, so no close callback remains.
        self.save_preferences();
    }

    pub(super) fn status(&self, snapshot: Option<&Snapshot>) {
        if !self.background {
            return;
        }
        let Some(bar) = &self.native else { return };
        let state = if self.paused {
            "已暂停"
        } else if self.error.is_some() {
            "数据已过期"
        } else if let Some(s) = snapshot {
            let state = if self.idle {
                format!(
                    "后台每 {} 秒 · {}",
                    self.prefs.background_seconds,
                    clock(s.wall)
                )
            } else {
                format!("更新于  {}", sample_clock(s.wall, self.period()))
            };
            let cpu = s.cpu.map(Load::busy);
            let used = s.pages.and_then(Pages::used);
            let memory_ratio = used
                .ok()
                .zip(s.total.ok())
                .filter(|(_, total)| *total > 0)
                .map(|(n, total)| n as f64 / total as f64);
            bar.status(
                &state,
                &display(cpu, |v| format!("{v:.1}%")),
                &display(used, bytes),
                [cpu.ok().map(|v| v / 100.), memory_ratio],
            );
            return;
        } else {
            "采样中"
        };
        bar.status(state, "—", "—", [None, None]);
    }

    // Unlike toolbar actions these must work even when there is no UI frame.
    pub(super) fn session(&mut self, app: &mut AppControl) -> bool {
        let mut show = app.reopened();
        while let Some(event) = self.native.as_ref().and_then(Toolbar::next_session) {
            match event {
                Session::ShowMain => show = true,
                Session::BackgroundInterval(seconds) => self.change_background_interval(seconds),
                Session::ToggleBackground => {
                    self.background = self
                        .native
                        .as_ref()
                        .is_some_and(|bar| bar.set_background(!self.background));
                    self.status(self.snapshot.as_deref());
                }
            }
        }

        if app.windows().is_empty() {
            if !self.background || self.native.is_none() {
                self.monitor = None;
                self.details = None;
                app.quit();
                return false;
            }
            if !self.idle {
                self.enter_background();
            }
            self.collect();
            if show {
                app.open_window(Window::MAIN, options(&self.prefs));
                // CPUI creates the window after update returns. Attach to the
                // new NSWindow on the next event, including while paused.
                app.waker().wake();
            }
            return false;
        }
        if self.idle {
            self.leave_background();
            // The reopen request was consumed before CPUI created this window.
            // Focus it now that the app is back to its regular Dock policy.
            show = true;
            if !self
                .native
                .as_ref()
                .is_some_and(|bar| bar.reattach(self.prefs.size))
            {
                self.native = None;
                self.background = false;
            }
        }
        if show {
            app.focus_window(Window::MAIN);
        }
        true
    }

    pub(super) fn enter_background(&mut self) {
        // Finish any published foreground batch, then release window state.
        // Only the bounded system series and machine counters cross the boundary.
        self.collect();
        let mut bar = self.native.take();
        if let Some(bar) = &mut bar {
            bar.detach();
            bar.set_menu_only(true);
        }
        *self = Self {
            prefs: std::mem::take(&mut self.prefs),
            persist_prefs: self.persist_prefs,
            uid: self.uid,
            native: bar,
            monitor: self.monitor.take(),
            network: self.network.clone(),
            history: std::mem::take(&mut self.history),
            snapshot: self.snapshot.as_deref().map(|s| Arc::new(s.system_only())),
            error: self.error,
            background: true,
            idle: true,
            paused: self.paused,
            ..Self::default()
        };
        self.schedule_background();
    }

    fn schedule_background(&mut self) {
        let period = self.background_period();
        self.history.background(period);
        if !self.paused
            && let Some(monitor) = &mut self.monitor
        {
            monitor.background(period, self.history.seed(self.snapshot.as_deref()));
        }
        self.status(self.snapshot.as_deref());
    }

    pub(super) fn leave_background(&mut self) {
        // Finder/Launch Services can also reopen us without using the menu.
        if let Some(bar) = &self.native {
            bar.set_menu_only(false);
        }
        self.collect();
        self.idle = false;
        let period = self.period();
        if !self.paused
            && let Some(monitor) = &mut self.monitor
        {
            monitor.reopen(period, self.history.seed(self.snapshot.as_deref()));
        }
        self.status(self.snapshot.as_deref());
    }
}
