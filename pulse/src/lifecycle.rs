//! Opt-in window lifecycle check. Does not load or write user preferences.
use super::*;
use cpui::Window;
use std::time::Instant;

#[cfg(feature = "memory-stats")]
mod allocations;

pub fn run() -> Result<(), cpui::Error> {
    let child = std::env::args().any(|s| s == "--exit-child").then(|| {
        std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("test child")
    });
    let memory = std::env::args().any(|s| s == "--memory");
    let controls = std::env::args().any(|s| s == "--memory-controls");
    let cycles = std::env::args().any(|s| s == "--memory-cycles");
    let foreground = std::env::args().any(|s| s == "--memory-foreground");
    let pages = std::env::args().any(|s| s == "--memory-pages");
    let cpu = std::env::args().any(|s| s == "--cpu");
    let mut prefs = Prefs::default();
    if cpu || cycles || foreground {
        prefs.seconds = 0.5;
    }
    if controls {
        prefs.size = (1280., 860.);
        prefs.background_seconds = 2;
    }
    if memory {
        prefs.tree = true;
    } else if std::env::args().any(|s| s == "--apps") {
        prefs.apps = true;
    }
    let background = memory
        || pages
        || cycles
        || controls
        || cpu
        || std::env::args().any(|s| s == "--background");
    cpui::run(
        options(&prefs),
        Trial {
            child,
            app: Pulse {
                uid: pulse_macos::my_uid(),
                prefs,
                background,
                ..Pulse::default()
            },
            started: Instant::now(),
            phase: 0,
            frames: 0,
            background,
            change_rate: std::env::args().any(|s| s == "--change-rate"),
            memory,
            controls,
            cycles,
            native_check: cycles && std::env::args().any(|s| s == "--native-check"),
            resize_step: 0,
            foreground,
            pages,
            cpu,
            inspect: false,
            last_sample: 0,
        },
    )
}
struct Trial {
    child: Option<std::process::Child>,
    app: Pulse,
    started: Instant,
    phase: u64,
    frames: u64,
    background: bool,
    change_rate: bool,
    memory: bool,
    controls: bool,
    cycles: bool,
    native_check: bool,
    resize_step: u32,
    foreground: bool,
    pages: bool,
    cpu: bool,
    inspect: bool,
    last_sample: u64,
}

impl App for Trial {
    fn ui(&mut self, ui: &mut Ui) {
        if self.frames == 0 && self.last_sample == 0 {
            eprintln!("first UI callback {:?}", self.started.elapsed());
        }
        self.frames += 1;
        self.app.ui(ui);
        if self.native_check && ui.window() == Window::MAIN && (1..=120).contains(&self.resize_step)
        {
            // Make the two builds request exactly the same 120 sizes. Two
            // round trips, including a final return to the original size.
            let t = (self.resize_step % 60).abs_diff(30);
            let d = 30 - t;
            ui.set_window_size(1120 + 12 * d as i32, 760 + 3 * d as i32);
            self.resize_step += 1;
            ui.request_repaint_after(Duration::from_millis(8));
        }
        if self.cpu
            && ui.window() == Window::MAIN
            && (35..47).contains(&self.last_sample)
            && let (Some(area), Some(s)) = (&self.app.area, &self.app.snapshot)
        {
            let step = (self.last_sample - 35) * 30
                + (s.begin.elapsed().as_millis() * 60 / 1000).min(29) as u64;
            ui.set_scroll_offset(area, step as f32 * 41.);
            ui.request_repaint_after(Duration::from_millis(16));
        }
        if self.inspect
            && ui.window() == Window::MAIN
            && let Some(s) = &self.app.snapshot
            && let Some(p) = s
                .rows
                .iter()
                .find(|p| p.key.pid as u32 == std::process::id())
        {
            self.inspect = false;
            let d = self
                .app
                .details
                .get_or_insert_with(|| detail::Details::new(ui.waker()));
            d.open(ui, p, None);
        }
    }
    fn update(&mut self, c: &mut AppControl) {
        if self.foreground && !c.windows().contains(&Window::MAIN) {
            c.quit();
            return;
        }
        if self.cpu {
            self.app.update(c);
            self.measure_cpu(c);
            return;
        }
        if let Some(child) = &mut self.child {
            // This trial has no user-supplied PID. Never display or enable
            // actions on anything except the child owned by this window.
            if c.windows().is_empty() || self.started.elapsed().as_secs() >= 90 {
                drop(child.stdin.take());
                let _ = child.wait();
                c.quit();
                return;
            }
            if let Ok(Some(status)) = child.try_wait() {
                eprintln!("test child: {status}");
                c.quit();
                return;
            }
            self.app.update(c);
            if let Some(s) = &self.app.snapshot {
                let mut only = s.system_only();
                if let Some(p) = s.rows.iter().find(|p| p.key.pid as u32 == child.id()) {
                    only.index.insert(p.key, 0);
                    only.rows.push(p.clone());
                    if self.phase == 0 {
                        self.app.view.selected = Some(p.key);
                        self.phase = 1;
                    }
                }
                self.app.snapshot = Some(Arc::new(only));
            }
            return;
        }
        if self.phase == 0 {
            self.phase = 1;
            let waker = c.waker();
            let seconds = if self.foreground {
                125
            } else if self.pages || self.cycles || self.controls {
                52
            } else {
                32
            };
            std::thread::spawn(move || {
                for _ in 0..seconds {
                    std::thread::sleep(Duration::from_secs(1));
                    waker.wake()
                }
            });
        }
        let window = Window::MAIN;
        let elapsed = self.started.elapsed().as_secs();
        if self.background || !c.windows().is_empty() {
            self.app.update(c);
        }
        if self.memory || self.pages || self.cycles || self.controls || self.foreground {
            self.measure(c, elapsed);
            return;
        }
        if self.background {
            if self.change_rate && self.app.idle && elapsed >= 6 {
                self.change_rate = false;
                self.app.change_background_interval(2);
                eprintln!(
                    "t={:.3} background=2s",
                    self.started.elapsed().as_secs_f32()
                );
            }
            if let Some(s) = &self.app.snapshot
                && s.generation != self.last_sample
            {
                self.last_sample = s.generation;
                eprintln!(
                    "t={:.3} windows={} generation={} system_cpu={} memory={} process_cpu={}/{} history(count,joined)={:?}",
                    self.started.elapsed().as_secs_f32(),
                    c.windows().len(),
                    s.generation,
                    s.cpu.is_ok(),
                    s.pages.and_then(Pages::used).is_ok(),
                    s.rows.iter().filter(|p| p.cpu.is_ok()).count(),
                    s.rows.len(),
                    self.app.history.stats()
                );
            }
            match (self.phase, elapsed) {
                (1, 4..) => {
                    self.phase = 2;
                    c.close_window(window);
                }
                (2, 12..) => {
                    self.phase = 3;
                    c.open_window(window, options(&self.app.prefs));
                    c.waker().wake();
                }
                (3, 15..) => c.quit(),
                _ => {}
            }
            return;
        }
        let phase = 1 + elapsed / 3;
        if phase <= self.phase {
            return;
        }
        self.phase = phase;
        let s = self.app.snapshot.as_ref();
        let own = s.and_then(|s| {
            s.rows
                .iter()
                .find(|p| p.key.pid as u32 == std::process::id())
        });
        eprintln!(
            "t={elapsed} windows={} visible={} minimized={} frames={} sample={:?} self(cpu,footprint)={:?}",
            c.windows().len(),
            c.is_window_visible(window),
            c.is_window_minimized(window),
            self.frames,
            s.map(|s| s.generation),
            own.map(|p| (p.cpu, p.memory))
        );
        match phase {
            2 => c.minimize_window(window),
            3 => c.focus_window(window),
            4 => c.hide_window(window),
            5 => {
                c.close_window(window);
                self.app = Pulse {
                    uid: pulse_macos::my_uid(),
                    ..Pulse::default()
                };
            }
            6 => c.open_window(window, options(&self.app.prefs)),
            _ => c.quit(),
        }
    }
}

impl Trial {
    // Only the scroll phase requests timed redraws. "frames" counts UI
    // callbacks across both windows, including layout passes, not displayed FPS.
    fn measure_cpu(&mut self, c: &mut AppControl) {
        if self.started.elapsed() > Duration::from_secs(40) || c.windows().is_empty() {
            c.quit();
            return;
        }
        let Some(s) = &self.app.snapshot else { return };
        if s.generation == self.last_sample {
            return;
        }
        self.last_sample = s.generation;
        let own = s
            .rows
            .iter()
            .find(|p| p.key.pid as u32 == std::process::id());
        eprintln!(
            "t={:.3} tick={} frames={} rows={} cpu={:.2} sample_ms={:.2}",
            self.started.elapsed().as_secs_f64(),
            s.generation,
            self.frames,
            self.app.view.keys.len(),
            own.and_then(|p| p.cpu.ok()).unwrap_or_default(),
            (s.end - s.begin).as_secs_f64() * 1000.
        );
        self.frames = 0;
        match s.generation {
            13 => self.inspect = true,
            23 => self.app.query = std::process::id().to_string(),
            33 => {
                c.close_window(detail::window());
                self.app.clear_search();
            }
            47 => self.app.toggle_tree(),
            57.. => c.quit(),
            _ => {}
        }
    }

    fn measure(&mut self, c: &mut AppControl, elapsed: u64) {
        if elapsed < self.phase {
            return;
        }
        self.phase = elapsed + 1;
        if let Ok((footprint, rss)) = pulse_macos::own_memory() {
            let mib = |n: u64| n as f64 / 1048576.;
            #[cfg(feature = "memory-stats")]
            let stats = {
                let (live, peak) = allocations::snapshot();
                format!(
                    " rust={:.3} rust_peak={:.3}",
                    mib(live as u64),
                    mib(peak as u64)
                )
            };
            #[cfg(not(feature = "memory-stats"))]
            let stats = "";
            eprintln!(
                "t={elapsed:02} windows={} footprint={:.2} rss={:.2} heap={:.2}{stats} MiB inspector={} page={:?} rows={}",
                c.windows().len(),
                mib(footprint),
                mib(rss),
                mib(pulse_macos::own_heap_bytes()),
                self.app.details.is_some(),
                self.app.prefs.page,
                self.app.apps.len(&self.app.view)
            );
        }
        if self.foreground {
            // Five identical rounds, then leave a single filtered row in view.
            match elapsed {
                120.. => c.quit(),
                105 => self.app.query = std::process::id().to_string(),
                5..=104 => match (elapsed - 5) % 20 {
                    0 => self.app.switch_page(Page::Memory),
                    2 => self.app.switch_page(Page::Energy),
                    4 => self.app.switch_page(Page::Disk),
                    6 => self.app.switch_page(Page::Network),
                    8 => self.app.switch_page(Page::Cpu),
                    9 => self.inspect = true,
                    11 => c.close_window(detail::window()),
                    step @ 12..=15 => {
                        self.app.view.selected =
                            self.app.view.keys.get((step as usize - 11) * 100).copied();
                        self.app.reveal_selection = true;
                    }
                    16 => self.app.query = std::process::id().to_string(),
                    18 => self.app.clear_search(),
                    _ => return,
                },
                _ => return,
            }
            c.waker().wake();
            return;
        }
        if self.controls {
            // Run with no saved settings or MCP grant. Exercise the same deferred
            // panel request that comes from the menu bar when no window exists.
            match elapsed {
                6 => self.app.query = std::process::id().to_string(),
                10 => self.app.clear_search(),
                12 | 28 => self.app.settings.pending = true,
                16 | 32 => c.close_window(settings::window()),
                18 => self.app.switch_page(Page::Memory),
                20 | 36 => c.close_window(Window::MAIN),
                44.. => c.quit(),
                _ => return,
            }
            c.waker().wake();
            return;
        }
        if self.native_check {
            match elapsed {
                1 => self.app.switch_page(Page::Memory),
                2 => self.app.switch_page(Page::Energy),
                3 => self.app.switch_page(Page::Disk),
                4 => self.app.switch_page(Page::Network),
                5 => self.app.show_connections(),
                6 => self.app.switch_page(Page::Cpu),
                7 => self.app.query = std::process::id().to_string(),
                8 => self.inspect = true,
                10 => c.close_window(detail::window()),
                11 => self.app.settings.pending = true,
                12 => c.close_window(settings::window()),
                13 => self.app.clear_search(),
                14 => c.close_window(Window::MAIN),
                15 => c.open_window(Window::MAIN, options(&self.app.prefs)),
                16 => self.app.toggle_tree(),
                17 => self.resize_step = 1,
                23.. => {
                    assert_eq!(self.resize_step, 121, "resize replay incomplete");
                    c.quit();
                }
                _ => return,
            }
            c.waker().wake();
            return;
        }
        if self.cycles {
            if elapsed >= 47 {
                c.quit();
                return;
            }
            match elapsed % 8 {
                3 => self.app.query = std::process::id().to_string(),
                5 => c.close_window(Window::MAIN),
                0 if elapsed > 0 => c.open_window(Window::MAIN, options(&self.app.prefs)),
                _ => return,
            }
            c.waker().wake();
            return;
        }
        if self.pages {
            match elapsed {
                5..=36 => match (elapsed - 5) % 16 {
                    0 => self.app.switch_page(Page::Memory),
                    2 => self.app.switch_page(Page::Energy),
                    4 => self.app.switch_page(Page::Disk),
                    6 => self.app.switch_page(Page::Network),
                    9 => self.app.switch_page(Page::Cpu),
                    10 => self.app.query = std::process::id().to_string(),
                    14 => self.app.clear_search(),
                    _ => {}
                },
                37 => c.close_window(Window::MAIN),
                42 => c.open_window(Window::MAIN, options(&self.app.prefs)),
                48.. => c.quit(),
                _ => {}
            }
            c.waker().wake();
            return;
        }
        match elapsed {
            3 | 8 | 24 => self.inspect = true,
            6 | 11 | 27 => c.close_window(detail::window()),
            12..=16 => {
                self.app.view.selected = self
                    .app
                    .view
                    .keys
                    .get((elapsed as usize - 11) * 100)
                    .copied();
                self.app.reveal_selection = true;
            }
            18 => c.close_window(Window::MAIN),
            21 => c.open_window(Window::MAIN, options(&self.app.prefs)),
            30.. => c.quit(),
            _ => {}
        }
        c.waker().wake();
    }
}

/// A real AppKit window with fixed in-memory rows for layout checks and safe screenshots.
pub fn preview() -> Result<(), cpui::Error> {
    let mut app = crate::fixture::fixture();
    app.paused = true;
    app.prefs.tree = std::env::args().any(|s| s == "--tree");
    app.settings.pending = std::env::args().any(|s| s == "--settings");
    if std::env::args().any(|s| s == "--compact") {
        app.prefs.size = (860., 560.);
    }
    app.view.selected = Some(app.snapshot.as_ref().unwrap().rows[1].key);
    if std::env::args().any(|s| s == "--dark") {
        app.prefs.theme = 2;
    } else {
        app.prefs.theme = 1;
    }
    cpui::run(options(&app.prefs), Preview(app))
}
struct Preview(Pulse);
impl App for Preview {
    fn update(&mut self, app: &mut AppControl) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        if self
            .0
            .icons
            .sample
            .as_ref()
            .is_some_and(|icons| icons.is_empty())
        {
            self.0.icons.sample = Some(crate::fixture::sample_icons());
        }
        self.0.attach(app);
        self.0.session(app);
        if let Some(d) = &mut self.0.details {
            d.receive(app.windows());
        }
    }
    fn ui(&mut self, ui: &mut Ui) {
        self.0.ui(ui);
    }
}
