use super::fixture::fixture;
use super::*;
use cpui::{Context, Offscreen, Theme};

pub(super) fn save(screen: &Offscreen, name: &str) {
    if let Ok(dir) = std::env::var("PULSE_TEST_OUTPUT") {
        let s = screen.snapshot();
        let rgba: Vec<_> = s
            .pixels
            .iter()
            .flat_map(|v| [(v >> 16) as u8, (v >> 8) as u8, *v as u8, 255])
            .collect();
        std::fs::write(
            format!("{dir}/{name}.png"),
            cpui_render::png::encode(s.width, s.height, &rgba),
        )
        .unwrap();
    }
}
#[test]
fn main_window_releases_its_spare_between_samples() {
    assert_eq!(
        options(&Prefs::default()).spare_surface_idle_timeout,
        Some(Duration::from_millis(100))
    );
}

#[test]
fn tabs_keep_filter_and_selection_but_not_layout() {
    let mut app = fixture();
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    app.query = "3002".into();
    app.prefs.tree = true;
    ctx.frame(&mut screen, &mut app);
    let selected = app.view.first_match.unwrap();
    app.view.selected = Some(selected);
    for page in Page::ALL {
        app.switch_page(page);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.selected, Some(selected));
        assert!(app.prefs.tree && app.query == "3002");
        assert!(page.columns().contains(&app.prefs.layout().sort));
        assert!(app.prefs.layout().desc);
        app.prefs.layout_mut().desc = false;
        assert_eq!(
            app.network.load(std::sync::atomic::Ordering::Relaxed),
            page == Page::Network
        );
    }
    app.switch_page(Page::Cpu);
    assert!(!app.prefs.layout().desc);
    assert!(!app.network.load(std::sync::atomic::Ordering::Relaxed));
}
#[test]
fn legacy_user_width_recovers_without_resetting_other_columns() {
    let mut app = fixture();
    let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
    s.rows[0].uid = Ok(278);
    s.rows[1].uid = Ok(u32::MAX - 1);
    s.rows.truncate(13);
    s.index.retain(|_, i| *i < 13);
    for page in Page::ALL {
        app.switch_page(page);
        let user = page
            .columns()
            .iter()
            .position(|&c| c == Column::User)
            .unwrap();
        let layout = app.prefs.layout_mut();
        layout.sort = Column::User;
        layout.desc = true;
        layout.widths[1] = 111.;
        layout.widths[user] = 60.11328;
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(1290., 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        if page == Page::Cpu {
            save(&screen, "legacy-user-width");
        }
        assert_eq!(app.view.keys.last().unwrap().pid, 3002);
        let layout = app.prefs.layout_mut();
        assert_eq!(layout.widths[user], -1.);
        assert_eq!(layout.widths[1], 111.);
        assert_eq!(layout.sort, Column::User);
        assert!(layout.desc);
        layout.widths[user] = 210.;
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.prefs.layout().widths[user], 210.);
    }
}

#[test]
fn table_shows_account_names_and_only_details_include_uid() {
    let mut app = fixture();
    let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
    for (p, (uid, label, detail)) in s.rows.iter_mut().zip([
        (Ok(501), "demo", "demo (UID 501)"),
        (Ok(0), "root", "root (UID 0)"),
        (Ok(278), "_accessoryupdater", "_accessoryupdater (UID 278)"),
        (Ok(NOBODY_UID), "nobody", "nobody (UID -2)"),
        (Ok(3_000_000_000), "—", "UID 3000000000"),
        (Ok(65530), "—", "UID 65530"),
        (Err(Missing::Denied), "—", "—"),
    ]) {
        p.uid = uid;
        assert_eq!(
            uid.ok().and_then(|u| app.users.name(u)).unwrap_or("—"),
            label
        );
        assert_eq!(cell(p, Column::User, &app.users), detail);
    }
    for width in [860., 1120.] {
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(width, 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        save(&screen, &format!("accounts-{width}"));
    }
}

#[test]
fn desktop() {
    for (name, theme, w, h, scale) in [
        ("compact", Theme::light(), 860., 560., 1.),
        ("light", Theme::light(), 1120., 760., 1.),
        ("dark", Theme::dark(), 1120., 760., 1.),
        ("retina", Theme::light(), 1120., 760., 2.),
    ] {
        let mut app = fixture();
        let mut ctx = Context::new(style::theme(theme.is_dark()));
        let mut screen = Offscreen::new(w, h, scale).unwrap();
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.keys.len(), 1000);
        save(&screen, name);
        ctx.input.push_shortcut(Shortcut::command('f'));
        ctx.frame(&mut screen, &mut app);
        ctx.input.text = "3002".into();
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.keys.len(), 1);
        ctx.input.push_key(Key::Enter);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.selected.unwrap().pid, 3002);
        ctx.input.push_shortcut(Shortcut::command('i'));
        let frame = ctx.frame(&mut screen, &mut app);
        let [(window, options)] = frame.open_windows.as_slice() else {
            panic!("expected one inspector");
        };
        assert_eq!(*window, detail::window());
        assert_eq!(
            options.spare_surface_idle_timeout,
            Some(Duration::from_millis(100))
        );
        assert_eq!(options.parent, Some(cpui::Window::MAIN));
        assert!(options.centered);
        assert_eq!(options.position, None);
        let mut inspector = Context::new(style::theme(theme.is_dark()));
        inspector.set_windows(*window, &[cpui::Window::MAIN, *window]);
        let (width, height) = options.size;
        let mut panel = Offscreen::new(width, height, scale).unwrap();
        inspector.frame(&mut panel, &mut app);
        save(&panel, &format!("detail-{name}"));
        inspector.input.push_key(Key::Escape);
        assert!(inspector.frame(&mut panel, &mut app).close_window);
        app.details.as_mut().unwrap().receive(&[cpui::Window::MAIN]);
        assert_eq!(app.query, "3002");
        ctx.frame(&mut screen, &mut app);
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.query, "");
    }
}

#[test]
fn background_preserves_the_chart_not_the_table() {
    let mut app = fixture();
    let s = app.snapshot.as_ref().unwrap().clone();
    app.query = "3002".to_owned();
    app.view.selected = Some(s.rows[1].key);
    app.enter_background();
    assert!(app.query.is_empty() && app.view.selected.is_none() && app.details.is_none());
    let summary = app.snapshot.as_ref().unwrap();
    assert!(summary.rows.is_empty() && summary.index.is_empty());
    assert_eq!(summary.cpu.map(Load::busy), s.cpu.map(Load::busy));
    assert_eq!(
        summary.pages.and_then(Pages::used),
        s.pages.and_then(Pages::used)
    );
    assert_eq!(app.history.stats(), (60, true));
    app.leave_background();
    let mut point = s.system_only();
    point.wall += Duration::from_secs(4);
    point.generation += 1;
    app.history.push(&point, app.period());
    assert_eq!(app.history.stats(), (58, true)); // includes the left clipping point
    app.history.interrupt(app.period());
    point.wall += Duration::from_secs(1);
    point.generation += 1;
    app.history.push(&point, app.period());
    assert!(!app.history.stats().1);
}

#[test]
#[ignore = "Real macOS sampler; run on an idle machine to check wall-clock cadence"]
fn live_half_second_cadence() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = Pulse::default();
    app.prefs.seconds = 0.5;
    app.monitor = Some(Monitor::start(pulse_macos::Mac::default, move || {
        let _ = tx.send(());
    }));
    app.schedule();
    let mut times = Vec::new();
    for _ in 0..7 {
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        app.collect();
        assert!(app.error.is_none());
        times.push(app.snapshot.as_ref().unwrap().begin);
    }
    app.paused = true;
    app.schedule();
    assert!(rx.recv_timeout(Duration::from_millis(650)).is_err());
    let elapsed = times[6] - times[0];
    eprintln!("6 foreground intervals: {elapsed:?}");
    assert!(elapsed.abs_diff(Duration::from_secs(3)) < Duration::from_millis(300));
}

#[test]
#[ignore = "Real macOS sampler; exercise all rates and a delayed menu event loop"]
fn live_rate_switch_keeps_chart() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = Pulse::default();
    app.prefs.seconds = 0.5;
    app.monitor = Some(Monitor::start(pulse_macos::Mac::default, move || {
        let _ = tx.send(());
    }));
    let next = |app: &mut Pulse| {
        rx.recv_timeout(Duration::from_secs(7)).unwrap();
        app.collect();
        assert!(app.error.is_none());
        let s = app.snapshot.as_ref().unwrap();
        if s.generation > 1 {
            assert!(s.cpu.is_ok());
            assert_eq!(
                app.history.continuous_cpu_points(),
                s.generation as usize - 1
            );
        }
        eprintln!(
            "sample {}: {:?}, {} continuous deltas",
            s.generation,
            app.period(),
            app.history.continuous_cpu_points()
        );
    };
    app.schedule();
    next(&mut app);
    next(&mut app);
    // Let more than one reading arrive while the UI is tracking the menu.
    std::thread::sleep(Duration::from_millis(1250));
    next(&mut app);
    assert!(app.snapshot.as_ref().unwrap().generation >= 4);
    for ms in [1000, 2000, 5000, 500] {
        if ms == 500 {
            // Older than three fast periods but still within the slow period.
            std::thread::sleep(Duration::from_millis(1800));
        }
        app.change_interval(Duration::from_millis(ms));
        next(&mut app);
    }
    next(&mut app);
    app.paused = true;
    app.schedule();
    app.change_interval(Duration::from_secs(1));
    assert!(rx.recv_timeout(Duration::from_millis(1100)).is_err());
}

#[test]
fn half_second_history_covers_one_minute_and_survives_reopen() {
    let mut app = fixture();
    app.prefs.seconds = 0.5;
    let period = Duration::from_millis(500);
    assert_eq!(app.period(), period);
    let mut point = app.snapshot.as_ref().unwrap().system_only();
    for _ in 0..125 {
        point.wall += period;
        point.generation += 1;
        app.history.push(&point, app.period());
    }
    assert_eq!(app.history.stats(), (121, true)); // 120 half-second intervals
    assert_ne!(
        sample_clock(point.wall, period),
        sample_clock(point.wall + period, period)
    );
    app.enter_background();
    assert_eq!(app.background_period(), Duration::from_secs(5));
    app.leave_background();
    assert_eq!(app.period(), period);
}

#[test]
fn background_interval_is_independent_and_preserves_history() {
    let mut app = fixture();
    assert_eq!(app.background_period(), Duration::from_secs(5));
    app.change_background_interval(30);
    app.change_background_interval(0);
    assert_eq!(app.period(), Duration::from_secs(1));
    assert_eq!(app.background_period(), Duration::from_secs(30));
    app.enter_background();
    app.change_background_interval(2);
    assert_eq!(app.background_period(), Duration::from_secs(2));
    assert!(app.idle && app.snapshot.as_ref().unwrap().rows.is_empty());
    let mut point = app.snapshot.as_ref().unwrap().system_only();
    point.wall += Duration::from_secs(20);
    point.generation += 1;
    app.history.push(&point, app.background_period());
    assert_eq!(app.history.stats(), (42, true));
    app.leave_background();
    assert_eq!(app.period(), Duration::from_secs(1));
    point.wall += Duration::from_secs(6);
    point.generation += 1;
    app.history.push(&point, app.period());
    assert!(!app.history.stats().1);
}

#[test]
fn inspector_keeps_target_until_explicitly_reopened() {
    use cpui::Window;
    let mut app = fixture();
    app.paused = true;
    let mut main = Context::new(style::theme(true));
    let mut list = Offscreen::new(860., 560., 1.).unwrap();
    main.frame(&mut list, &mut app);
    let [first, second] = [app.view.keys[0], app.view.keys[1]];
    app.view.selected = Some(first);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    let windows = [Window::MAIN, detail::window()];
    main.set_windows(Window::MAIN, &windows);
    let mut info = Context::new(style::theme(true));
    info.set_windows(detail::window(), &windows);
    let mut panel = Offscreen::new(detail::SIZE.0, detail::SIZE.1, 1.).unwrap();
    let mut click = |app: &mut Pulse, right: f32, y| {
        info.frame(&mut panel, app);
        info.input.pointer = Some((detail::SIZE.0 - right, y));
        info.input.pressed = true;
        info.input.down = true;
        info.frame(&mut panel, app);
        info.input.down = false;
        info.input.released = true;
        info.frame(&mut panel, app).clipboard
    };
    let (cwd_y, path_y, command_y) = (301., 339., 381.);
    // The second process has no children. Its 27 pt total and 26 pt note
    // collapse; the two command areas share the extra space.
    let (leaf_command_y, parent_y) = (328., 455.);
    app.view.selected = Some(second);
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 35.), Some(first.pid.to_string()));
    assert_eq!(
        click(&mut app, 34., cwd_y).as_deref(),
        Some("/opt/example/Local Tools")
    );
    assert_eq!(
        click(&mut app, 34., path_y).as_deref(),
        Some("/opt/example/bin/node")
    );
    assert_eq!(click(&mut app, 34., command_y), None);
    click(&mut app, 84., command_y);
    let command = "node '/opt/example/Local Tools/worker.js' --stdio '--api-key=demo-only'";
    assert_eq!(click(&mut app, 34., command_y).as_deref(), Some(command));

    assert_eq!(click(&mut app, 34., 419.), None); // no extra path action beneath the command
    click(&mut app, 130., cwd_y); // no refresh control here anymore
    assert_eq!(click(&mut app, 34., command_y).as_deref(), Some(command));
    app.query = second.pid.to_string();
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 35.), None);
    assert_eq!(click(&mut app, 34., cwd_y), None);
    assert_eq!(click(&mut app, 34., command_y), None);
    main.input.push_shortcut(Shortcut::command('i'));
    let frame = main.frame(&mut list, &mut app);
    assert_eq!(frame.open_windows[0].0, detail::window());
    assert_eq!(click(&mut app, 34., 35.), Some(second.pid.to_string()));
    assert_eq!(click(&mut app, 34., leaf_command_y), None);
    click(&mut app, 84., parent_y);
    assert_eq!(
        click(&mut app, 34., parent_y).as_deref(),
        Some("node launcher.js '--port=1234'")
    );
    assert_eq!(click(&mut app, 34., leaf_command_y), None);
    click(&mut app, 84., leaf_command_y);
    assert_eq!(
        click(&mut app, 34., leaf_command_y).as_deref(),
        Some(command)
    );
    click(&mut app, 84., leaf_command_y);
    assert_eq!(click(&mut app, 34., leaf_command_y), None);
    click(&mut app, 84., leaf_command_y);
    // Reopening on another target must conceal both commands again, even
    // without an intervening filtered or stale frame. The synthetic launch
    // line starts with the fixture name; make it wider than the viewport.
    app.query.clear();
    let long = "x".repeat(2048);
    Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().rows[0].name = Ok(long.clone().into());
    main.frame(&mut list, &mut app);
    app.view.selected = Some(first);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., command_y), None);
    click(&mut app, 84., command_y);
    assert_eq!(
        click(&mut app, 34., command_y),
        Some(command.replacen("node", &long, 1))
    );
    Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().rows[0].name = Ok("node".into());
    app.view.selected = Some(second);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., parent_y), None);
    click(&mut app, 84., parent_y);
    click(&mut app, 84., leaf_command_y);
    info.frame(&mut panel, &mut app);
    save(&panel, "revealed");
}

#[test]
fn row_highlight_fills_the_list_between_symmetric_margins() {
    for dark in [false, true] {
        let mut app = fixture();
        app.query = "3001".into();
        let mut ctx = Context::new(style::theme(dark));
        let mut screen = Offscreen::new(860., 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.keys.len(), 1);
        ctx.input.pointer = Some((80., 78.));
        ctx.frame(&mut screen, &mut app);
        let theme = if dark { "dark" } else { "light" };
        save(&screen, &format!("single-row-{theme}"));
        let check = |screen: &Offscreen| {
            let s = screen.snapshot();
            // Above the text, below the header; compare against an unhighlighted stripe.
            let pixel = |x: usize, y: usize| s.pixels[y * s.width as usize + x];
            assert_ne!(pixel(790, 71), pixel(790, 123));
            let edge = style::LIST_INSET as usize + 1;
            for x in [edge, s.width as usize - 1 - edge] {
                assert_eq!(pixel(790, 71), pixel(x, 71));
            }
            for x in [edge - 1, s.width as usize - edge] {
                assert_eq!(pixel(790, 123), pixel(x, 71));
            }
        };
        check(&screen);
        app.view.selected = app.view.keys.first().copied();
        app.query.clear();
        ctx.input.pointer = None;
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.keys.len(), 1000);
        assert_eq!(app.view.selected, app.view.keys.first().copied());
        check(&screen);
        ctx.input.pointer = Some((80., 78.));
        ctx.input.scroll = 650.;
        ctx.frame(&mut screen, &mut app);
        ctx.frame(&mut screen, &mut app);
        save(&screen, &format!("scrolling-{theme}"));
    }
}

#[test]
fn process_and_connection_rows_keep_the_hover_fade() {
    for connections in [false, true] {
        let mut app = fixture();
        if connections {
            app.show_connections();
        }
        let theme = style::theme(false);
        assert!(theme.motion > 0.);
        let mut ctx = Context::new(theme);
        let mut screen = Offscreen::new(1120., 560., 1.).unwrap();
        let mut now = std::time::Instant::now();
        let mut frame = |y| {
            now += Duration::from_millis(16);
            ctx.input.time = Some(now);
            ctx.input.pointer = Some((140., y));
            ctx.frame(&mut screen, &mut app);
            let s = screen.snapshot();
            s.pixels[73 * s.width as usize + 15]
        };
        // Move between the first two rows on a deterministic frame clock.
        let initial = frame(108.);
        let entering = frame(82.);
        for _ in 0..10 {
            frame(82.);
        }
        let highlighted = frame(82.);
        assert_ne!(highlighted, initial);
        assert_ne!(entering, highlighted);
        assert_ne!(frame(108.), initial);
        for _ in 0..10 {
            frame(108.);
        }
        assert_eq!(frame(108.), initial);
    }
}

#[test]
fn dragging_scrollbar_keeps_partial_rows_live_across_refresh() {
    struct Drag(Pulse, f32);
    impl App for Drag {
        fn ui(&mut self, ui: &mut Ui) {
            self.0.ui(ui);
            self.1 = ui
                .scroll_metrics(self.0.area.as_ref().unwrap())
                .map_or(0., |m| m.progress());
        }
    }
    fn resample(app: &mut Pulse) {
        let old = app.snapshot.as_ref().unwrap();
        let mut s = old.system_only();
        s.rows = old.rows.clone();
        s.index = old.index.clone();
        s.generation += 1;
        // No readable start time: even unchanged PIDs get a new key each sample.
        for p in &mut s.rows[800..] {
            let i = s.index.remove(&p.key).unwrap();
            p.key.start = Start::Temporary(s.generation);
            p.started = Err(Missing::Denied);
            p.cpu = Err(Missing::Denied);
            s.index.insert(p.key, i);
        }
        app.accept_snapshot(Arc::new(s));
    }
    for tree in [false, true] {
        let mut app = Drag(fixture(), 0.);
        app.0.prefs.tree = tree;
        resample(&mut app.0);
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(860., 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        let selected = app.0.view.keys[0];
        app.0.view.selected = Some(selected);
        ctx.input.pointer = Some((845., 80.));
        ctx.frame(&mut screen, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut screen, &mut app);
        for x in [845., 730.] {
            resample(&mut app.0);
            ctx.input.pointer = Some((x, 440.));
            ctx.frame(&mut screen, &mut app);
            assert!(app.1 > 0.99, "scroll progress: {}", app.1);
            assert!(app.0.frozen_rows.is_none());
            save(&screen, "drag-bottom");
            let s = app.0.snapshot.as_ref().unwrap();
            for &key in app.0.view.keys.iter().rev().take(20) {
                assert!(!key.reliable());
                assert!(
                    s.get(key).is_some(),
                    "stale key {key:?} at {}",
                    s.generation
                );
            }
        }
        resample(&mut app.0);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.0.view.selected, Some(selected));
        let s = app.0.snapshot.as_ref().unwrap();
        assert!(app.0.view.keys.iter().all(|&k| s.get(k).is_some()));
    }
}

#[test]
fn pressed_row_does_not_retarget_a_reused_pid() {
    let mut app = fixture();
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    let original = app.view.keys[0];
    let previous = Arc::downgrade(app.snapshot.as_ref().unwrap());
    ctx.input.pointer = Some((60., 78.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    for _ in 0..2 {
        let old = app.snapshot.as_ref().unwrap();
        let mut next = old.system_only();
        next.generation += 1;
        let mut replacement = old.rows[0].clone();
        replacement.key.start = Start::Mach(99999);
        replacement.name = Ok("replacement".into());
        next.index.insert(replacement.key, 0);
        next.rows.push(replacement);
        app.accept_snapshot(Arc::new(next));
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.view.keys[0], original);
        assert!(app.frozen_rows.as_ref().unwrap().get(original).is_some());
    }
    ctx.input.down = false;
    ctx.input.released = true;
    assert!(ctx.frame(&mut screen, &mut app).open_windows.is_empty());
    assert_eq!(app.view.selected, None);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.keys[0].pid, original.pid);
    assert_ne!(app.view.keys[0], original);
    assert_eq!(app.view.selected, None);
    assert!(previous.upgrade().is_none());
}

#[test]
fn holding_mouse_across_refresh_preserves_identity() {
    let mut app = fixture();
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    let original = app.view.keys[0];
    ctx.input.pointer = Some((60., 78.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut screen, &mut app);
    let new = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
    new.generation += 1;
    new.rows[1].cpu = Ok(200.);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.keys[0], original);
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected, Some(original));
    ctx.frame(&mut screen, &mut app);
    assert_ne!(app.view.keys[0], original);
    assert_eq!(app.view.selected, Some(original));
    ctx.input.pointer = Some((315., 51.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut screen, &mut app);
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    assert!(!app.prefs.cpu.desc);
    assert_eq!(app.view.selected, Some(original));
}

#[test]
fn refresh_does_not_scroll_back_to_selection() {
    struct Observed(Pulse, f32);
    impl App for Observed {
        fn ui(&mut self, ui: &mut Ui) {
            self.0.ui(ui);
            self.1 = ui.scroll_offset(self.0.area.as_ref().unwrap());
        }
    }
    for tree in [false, true] {
        let mut app = Observed(fixture(), 0.);
        app.0.prefs.tree = tree;
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(860., 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        ctx.input.pointer = Some((80., 78.));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut screen, &mut app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut app);
        let key = app.0.view.selected.unwrap();
        ctx.input.scroll = 650.;
        ctx.frame(&mut screen, &mut app);
        ctx.frame(&mut screen, &mut app);
        let scrolled = app.1;
        assert!(scrolled > 500.);
        for cpu in [0., 200., 0.] {
            let s = Arc::get_mut(app.0.snapshot.as_mut().unwrap()).unwrap();
            s.generation += 1;
            s.rows[0].cpu = Ok(cpu);
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.0.view.selected, Some(key));
            assert_eq!(app.1, scrolled);
        }
        // A deliberate arrow press still starts at the process's new index.
        let i = app.0.view.keys.iter().position(|k| *k == key).unwrap();
        assert!(i > 900);
        let previous = app.0.view.keys[i - 1];
        ctx.input.push_key(Key::Up);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.0.view.selected, Some(previous));
        assert!(app.1 > scrolled);
        let after_navigation = app.1;
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut screen, &mut app);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.0.view.selected, None);
        assert_eq!(app.1, after_navigation);
    }
}

#[test]
fn secondary_click_keeps_the_hit_identity_across_refresh() {
    for tree in [false, true] {
        let mut app = fixture();
        app.prefs.tree = tree;
        let mut ctx = Context::new(style::theme(false));
        let mut screen = Offscreen::new(860., 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        let key = app.view.keys[1];
        app.view.selected = Some(app.view.keys[0]);
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        s.rows[0].cpu = Ok(0.);
        s.generation += 1;
        ctx.input.pointer = Some((240., 104.));
        ctx.input.secondary = true;
        ctx.frame(&mut screen, &mut app);
        assert!(app.menu);
        assert_eq!(app.view.selected, Some(key));
        app.row_target = Some(key);
        assert_eq!(app.take_row_target(), Some(key));
        assert_eq!(app.take_row_target(), None);
        app.row_target = Some(key);
        Arc::get_mut(app.snapshot.as_mut().unwrap())
            .unwrap()
            .index
            .remove(&key);
        assert_eq!(app.take_row_target(), None);
    }
}

#[test]
fn deselect_clicks_and_double_click_inspector() {
    let mut app = fixture();
    app.query = "3001".into();
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    let mut click = |app: &mut Pulse, x, y| {
        ctx.input.pointer = Some((x, y));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut screen, app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut screen, app).open_windows
    };
    click(&mut app, 80., 78.);
    assert!(app.view.selected.is_some());
    click(&mut app, 130., 78.);
    assert!(app.view.selected.is_none());
    click(&mut app, 80., 78.);
    click(&mut app, 80., 155.);
    assert!(app.view.selected.is_none());
    assert_eq!(app.query, "3001");
    click(&mut app, 80., 78.);
    let opened = click(&mut app, 80., 78.);
    assert_eq!(opened[0].0, detail::window());
    assert_eq!(app.view.selected.unwrap().pid, 3001);
}

#[test]
fn tree_switch_disclosure_navigation_and_search() {
    let mut app = fixture();
    app.paused = true;
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(1120., 760., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.input.push_shortcut(Shortcut::command('3'));
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    assert!(app.prefs.tree);
    assert_eq!(app.view.tree_row(0).unwrap().expanded, Some(true));
    save(&screen, "tree");
    ctx.input.pointer = Some((style::CONTENT_INSET + 10., 78.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut screen, &mut app);
    ctx.input.down = false;
    ctx.input.released = true;
    let result = ctx.frame(&mut screen, &mut app);
    assert!(result.open_windows.is_empty());
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.keys.len(), 999);
    assert_eq!(app.view.selected.unwrap().pid, 3001);
    ctx.input.push_key(Key::Right);
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.keys.len(), 1000);
    ctx.input.push_key(Key::Right);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected.unwrap().pid, 3002);
    ctx.input.push_key(Key::Left);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected.unwrap().pid, 3001);
    ctx.input.push_shortcut(Shortcut::command('f'));
    ctx.frame(&mut screen, &mut app);
    ctx.input.text = "3022".into();
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.matches, 1);
    assert_eq!(app.view.keys.len(), 3);
    ctx.input.push_key(Key::Enter);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected.unwrap().pid, 3022);
    save(&screen, "tree-search");
    ctx.input.push_shortcut(Shortcut::command('3'));
    ctx.frame(&mut screen, &mut app);
    assert!(!app.prefs.tree);
    assert_eq!(app.view.keys.len(), 1);
    assert_eq!(app.view.selected.unwrap().pid, 3022);
}

#[test]
#[ignore = "requires built pulse-mcp, local Unix sockets, and no other active Pulse MCP server"]
fn live_mcp_bridge() {
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
        sync::mpsc,
    };
    // Only the test process can appear in the shared test table.
    struct Own(pulse_macos::Mac);
    impl Source for Own {
        fn read(&mut self, g: u64) -> Raw {
            let mut raw = self.0.read(g);
            if let Ok(rows) = &mut raw.rows {
                rows.retain(|p| p.key.pid as u32 == std::process::id());
            }
            raw
        }
        fn read_system(&mut self) -> Raw {
            self.0.read_system()
        }
    }
    let path = std::env::var("PULSE_MCP_BIN").expect("set PULSE_MCP_BIN to the packaged pulse-mcp");
    let (tx, rx) = mpsc::channel();
    let mut app = Pulse {
        uid: pulse_macos::my_uid(),
        ..Default::default()
    };
    let network = app.network.clone();
    app.monitor = Some(Monitor::start(
        move || Own(pulse_macos::Mac::with_network(network)),
        move || {
            let _ = tx.send(());
        },
    ));
    let tick = |app: &mut Pulse| {
        // A slow diagnostic may leave a wake queued after leave_background
        // has collected its update, or after configure discarded that epoch.
        // Wait for a genuinely new sample, not just a notification.
        let previous = app.snapshot.as_ref().map(|s| s.generation);
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        loop {
            rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("no new monitor generation");
            app.collect();
            if let Some(s) = &app.snapshot
                && Some(s.generation) != previous
            {
                break s.generation;
            }
        }
    };
    app.change_background_interval(1);
    app.schedule();
    tick(&mut app);
    tick(&mut app);
    app.set_mcp(true);
    assert!(app.mcp.is_some());
    let mut clients: Vec<_> = (0..2)
        .map(|_| {
            let mut child = Command::new(&path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let reader = BufReader::new(child.stdout.take().unwrap());
            (child, reader)
        })
        .collect();
    let mut send = |idx: usize, method: &str, params: Value| {
        let (child, reader) = &mut clients[idx];
        let mut req = json!({"jsonrpc":"2.0","method":method,"params":params});
        let notif = method.starts_with("notifications/");
        if !notif {
            req["id"] = json!(1);
        }
        writeln!(child.stdin.as_mut().unwrap(), "{req}").unwrap();
        if notif {
            return Value::Null;
        }
        let mut buf = String::new();
        reader.read_line(&mut buf).unwrap();
        let mut reply: Value = serde_json::from_str(&buf).unwrap();
        assert_eq!(reply["id"], 1);
        reply["result"].take()
    };
    for i in 0..2 {
        send(
            i,
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
        );
        send(i, "notifications/initialized", json!({}));
        assert_eq!(
            send(i, "tools/list", json!({}))["tools"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
    }
    let overview = json!({"name":"get_overview"});
    let list = json!({"name":"list_processes","arguments":{"limit":1}});
    let sample = send(0, "tools/call", list.clone());
    let row = &sample["structuredContent"]["data"]["processes"][0];
    assert_eq!(row["pid"], std::process::id());
    for field in [
        "cpu_time_ns",
        "threads",
        "started_at_ms",
        "energy_j",
        "power_mw",
        "wakeups_per_sec",
        "read_bytes",
        "write_bytes",
        "rss_bytes",
    ] {
        assert!(row[field].is_number(), "{field}: {}", row["missing"]);
    }
    assert!(sample["structuredContent"]["data"]["account"]["username"].is_string());
    let snapshot = app.snapshot.as_ref().unwrap();
    let expected = &snapshot.rows[0];
    for (key, value) in [
        ("power_mw", Column::Power.rate(expected).unwrap()),
        (
            "energy_j",
            Column::Energy.counter(expected).unwrap() as f64 / 1e9,
        ),
        ("wakeups_per_sec", Column::Wakes.rate(expected).unwrap()),
    ] {
        assert!((row[key].as_f64().unwrap() - value).abs() < 1e-6);
    }
    let details = json!({"name":"get_process","arguments":{"process_ref":row["process_ref"]}});
    for _ in 0..8 {
        let r = send(1, "tools/call", overview.clone());
        assert_eq!(
            r["structuredContent"]["generation"],
            sample["structuredContent"]["generation"]
        );
    }
    let r = send(0, "tools/call", overview);
    assert_eq!(
        r["structuredContent"]["data"]["capabilities"]["memory_breakdown"],
        "available"
    );
    for key in ["identity", "inventory"] {
        assert_eq!(
            r["structuredContent"]["data"]["capabilities"][key],
            "enabled"
        );
    }
    let identity = json!({"name":"get_process","arguments":{"process_ref":row["process_ref"],"include":["identity","memory_growth","subtree"]}});
    let r = send(1, "tools/call", identity);
    let data = &r["structuredContent"]["data"];
    assert!(data["identity"]["signature"].is_object());
    assert_eq!(data["subtree"]["members"], 1);
    assert_eq!(data["subtree"]["memory_bytes"], data["memory_bytes"]);
    assert_eq!(data["subtree"]["cpu_percent"], data["cpu_percent"]);
    assert_eq!(
        r["structuredContent"]["data"]["memory_growth"]["status"],
        "warming_up"
    );
    // Delay the GUI drain for a full tick. Both clients must already see
    // the next sample, and draining it must not publish a duplicate point.
    let shown = snapshot.generation;
    rx.recv_timeout(Duration::from_secs(6)).unwrap();
    let history = json!({"name":"get_overview","arguments":{"trend_seconds":60}});
    let fresh = send(0, "tools/call", history.clone());
    let fresh = &fresh["structuredContent"];
    let updated = fresh["generation"].as_u64().unwrap();
    assert!(updated > shown);
    assert_eq!(app.snapshot.as_ref().unwrap().generation, shown);
    let other = send(1, "tools/call", list.clone());
    assert_eq!(other["structuredContent"]["generation"], updated);
    app.collect();
    let drained = app.snapshot.as_ref().unwrap();
    assert_eq!(drained.generation, updated);
    let power = other["structuredContent"]["data"]["processes"][0]["power_mw"]
        .as_f64()
        .unwrap();
    assert!((power - Column::Power.rate(&drained.rows[0]).unwrap()).abs() < 1e-6);
    assert_eq!(
        send(0, "tools/call", history.clone())["structuredContent"]["data"]["trends"]["points"],
        fresh["data"]["trends"]["points"]
    );
    app.switch_page(Page::Network);
    app.enter_background();
    assert!(!app.network.load(std::sync::atomic::Ordering::Relaxed));
    let generation = tick(&mut app);
    let result = send(0, "tools/call", history.clone());
    let data = &result["structuredContent"]["data"];
    let points = data["trends"]["points"].as_array().unwrap();
    assert!(points.len() >= 2);
    assert_eq!(points.last().unwrap()["generation"], generation);
    assert_eq!(
        points.last().unwrap()["readable_power_mw"],
        data["energy"]["readable_power_mw"]
    );
    assert_eq!(data["energy"]["coverage"]["eligible"], 1);
    assert!(data["disk"]["read_bytes"].is_number());
    assert!(data["network"]["received_bytes"].is_number());
    let r = send(1, "tools/call", details.clone());
    let s = &r["structuredContent"];
    assert_eq!(s["generation"], generation);
    assert_eq!(s["configured_interval_ms"], 1000);
    assert!(s["interval_ms"].is_number() && s["data"]["cpu_percent"].is_number());
    // No connection page and no nettop worker. Both clients see the test
    // listener, but the second client opts out of receiving addresses.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut connections = json!({"name":"list_connections","arguments":{
        "process_ref":row["process_ref"],"state":"listen","local_port":port}});
    let r = send(0, "tools/call", connections.clone());
    let data = &r["structuredContent"]["data"];
    assert_eq!(data["matched"], 1, "{r}");
    assert_eq!(data["connections"][0]["process_ref"], row["process_ref"]);
    assert_eq!(data["connections"][0]["local_scope"], "loopback");
    assert_eq!(data["connections"][0]["local_address"], "127.0.0.1");
    assert_eq!(
        data["connections"][0].get("remote_address"),
        Some(&Value::Null)
    );
    connections["arguments"]["include_addresses"] = json!(false);
    let r = send(1, "tools/call", connections.clone());
    let hidden = &r["structuredContent"]["data"]["connections"][0];
    assert_eq!(hidden["local_port"], port);
    assert!(hidden.get("local_address").is_none() && hidden.get("remote_address").is_none());
    let mut grouped = connections.clone();
    grouped["arguments"]["group_by"] = json!("process");
    let r = send(0, "tools/call", grouped);
    assert_eq!(
        r["structuredContent"]["data"]["groups"][0]["counts"]["listen"],
        1
    );
    drop(listener);
    let r = send(0, "tools/call", connections.clone());
    assert_eq!(r["structuredContent"]["data"]["matched"], 0);
    assert!(!app.network.load(std::sync::atomic::Ordering::Relaxed));
    let breakdown =
        json!({"name":"get_memory_breakdown","arguments":{"process_ref":row["process_ref"]}});
    let r = send(0, "tools/call", breakdown.clone());
    let memory = &r["structuredContent"]["data"];
    assert_eq!(memory["pid"], std::process::id());
    assert_eq!(memory["coverage"]["footprint"], "ok");
    assert_eq!(memory["coverage"]["heap"], "ok");
    assert_eq!(memory["coverage"]["peak"], "ok");
    let total: u64 = memory["footprint"]["categories_bytes"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(memory["footprint"]["total_bytes"], total);
    assert_eq!(memory["cached"], false);
    assert_eq!(memory["footprint_change"]["status"], "baseline");
    let cached = send(1, "tools/call", breakdown.clone());
    assert_eq!(cached["structuredContent"]["data"]["cached"], true);
    assert_eq!(
        cached["structuredContent"]["data"]["footprint_change"],
        memory["footprint_change"]
    );
    // Different heap option forces a fresh physical table, still in this grant.
    let mut fast = breakdown;
    fast["arguments"]["include_heap"] = json!(false);
    let fresh = send(0, "tools/call", fast.clone());
    let next = &fresh["structuredContent"]["data"];
    assert_eq!(next["cached"], false);
    let change = &next["footprint_change"];
    assert_eq!(change["status"], "ok");
    assert_eq!(change["from_ms"], memory["footprint"]["observed_at_ms"]);
    assert_eq!(change["to_ms"], next["footprint"]["observed_at_ms"]);
    let delta = next["footprint"]["total_bytes"].as_i64().unwrap() - total as i64;
    assert_eq!(change["delta_bytes"], delta);
    assert_eq!(
        change["categories_delta_bytes"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_i64().unwrap())
            .sum::<i64>(),
        delta
    );
    app.switch_page(Page::Cpu);
    app.leave_background();
    tick(&mut app);
    app.paused = true;
    app.schedule();
    let r = send(0, "tools/call", list.clone());
    assert_eq!(r["structuredContent"]["status"], "paused");
    assert!(r["structuredContent"].get("data").is_none());
    assert_eq!(
        send(0, "tools/call", history)["structuredContent"]["status"],
        "paused"
    );
    let r = send(0, "tools/call", connections.clone());
    assert_eq!(r["structuredContent"]["status"], "paused");
    assert!(r["structuredContent"].get("data").is_none());
    app.paused = false;
    app.schedule();
    tick(&mut app);
    let resumed = send(0, "tools/call", fast);
    assert_eq!(
        resumed["structuredContent"]["data"]["footprint_change"]["status"],
        "baseline"
    );
    app.enter_background();
    app.set_mcp(false);
    assert_eq!(send(1, "tools/call", connections)["isError"], true);
    assert!(app.snapshot.as_ref().unwrap().rows.is_empty());
    for i in 0..2 {
        assert_eq!(send(i, "tools/call", details.clone())["isError"], true);
    }
    tick(&mut app);
    assert!(app.snapshot.as_ref().unwrap().rows.is_empty());
    for (mut child, _) in clients {
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}

pub(super) fn press_at(ctx: &mut Context, screen: &mut Offscreen, app: &mut Pulse, x: f32, y: f32) {
    ctx.input.pointer = Some((x, y));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(screen, app);
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(screen, app);
    ctx.frame(screen, app);
}

#[test]
fn search_selector_keeps_the_query_and_dismisses_without_clearing() {
    let mut app = fixture();
    app.query = "node".into();
    let mut theme = style::theme(false);
    theme.motion = 0.;
    let mut ctx = Context::new(theme);
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    press_at(&mut ctx, &mut screen, &mut app, 716., 21.);
    save(&screen, "search-mode");
    assert!(app.menu);
    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.query, "node");
    assert!(!app.menu);
    press_at(&mut ctx, &mut screen, &mut app, 716., 21.);
    press_at(&mut ctx, &mut screen, &mut app, 735., 88.);
    assert_eq!(app.query, "cmd:node");
    assert!(!app.menu);
    ctx.input.text = "worker".into();
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.query, "cmd:worker");
    press_at(&mut ctx, &mut screen, &mut app, 716., 21.);
    save(&screen, "search-back");
    assert!(app.menu);
    press_at(&mut ctx, &mut screen, &mut app, 735., 59.);
    assert_eq!(app.query, "worker");
    press_at(&mut ctx, &mut screen, &mut app, 716., 21.);
    press_at(&mut ctx, &mut screen, &mut app, 735., 114.);
    assert_eq!(app.query, "cwd:worker");
    ctx.input.text = "/tmp/demo".into();
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.query, "cwd:/tmp/demo");
    assert!(!app.menu);
}

#[test]
fn scope_is_shared_but_display_modes_are_independent() {
    let mut app = fixture();
    assert_eq!(app.view_label(), "所有进程 · 列表");
    app.toggle_tree();
    app.mine = true;
    assert_eq!(app.view_label(), "我的进程 · 进程树");
    app.show_connections();
    assert_eq!(app.view_label(), "我的进程 · 列表");
    app.toggle_tree();
    assert_eq!(app.view_label(), "我的进程 · 按进程");
    app.toggle_apps();
    assert_eq!(app.view_label(), "我的进程 · 按应用");
    app.switch_page(Page::Cpu);
    assert_eq!(app.view_label(), "我的进程 · 进程树");
    app.show_list();
    app.show_list();
    assert_eq!(app.view_label(), "我的进程 · 列表");
    app.show_connections();
    assert_eq!(app.view_label(), "我的进程 · 按应用");
    app.show_list();
    assert_eq!(app.view_label(), "我的进程 · 列表");
}

#[test]
fn integrated_bar_keeps_hits_clear_of_window_buttons_and_handles_search() {
    let mut app = fixture();
    let mut ctx = Context::new(style::theme(false));
    ctx.set_title_bar_insets(cpui::TitleBarInsets::new(90., 0., 32.));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    for (i, page) in Page::ALL.into_iter().enumerate() {
        press_at(&mut ctx, &mut screen, &mut app, 300. + i as f32 * 51., 21.);
        assert_eq!(app.prefs.page, page);
    }
    press_at(&mut ctx, &mut screen, &mut app, 120., 21.);
    assert!(app.mine);
    press_at(&mut ctx, &mut screen, &mut app, 120., 21.);
    ctx.input.push_shortcut(Shortcut::command('3'));
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view_label(), "所有进程 · 进程树");
    save(&screen, "toolbar-860");
    press_at(&mut ctx, &mut screen, &mut app, 610., 21.);
    assert!(app.paused);
    press_at(&mut ctx, &mut screen, &mut app, 610., 21.);
    assert!(!app.paused);
    press_at(&mut ctx, &mut screen, &mut app, 795., 21.);
    ctx.input.text = "3022".into();
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.matches, 1);
    ctx.input.preedit = "拼".into();
    ctx.input.push_key(Key::Down);
    ctx.frame(&mut screen, &mut app);
    assert!(app.view.selected.is_none());
    ctx.input.preedit.clear();
    ctx.input.push_key(Key::Down);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected.unwrap().pid, 3022);
    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut screen, &mut app);
    assert!(app.query.is_empty());
}

#[test]
fn settings_panel_edits_preferences_without_changing_the_active_page() {
    let mut app = fixture();
    app.switch_page(Page::Memory);
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.input.push_shortcut(Shortcut::command(','));
    let frame = ctx.frame(&mut screen, &mut app);
    let [(win, options)] = frame.open_windows.as_slice() else {
        panic!("expected settings")
    };
    assert_eq!(*win, settings::window());
    assert_eq!(
        options.spare_surface_idle_timeout,
        Some(Duration::from_millis(100))
    );
    assert_eq!(options.parent, Some(cpui::Window::MAIN));
    let mut panel = Context::new(style::theme(false));
    let mut dark = style::theme(true);
    dark.motion = 0.;
    panel.set_themes(style::theme(false), dark);
    panel.set_windows(*win, &[cpui::Window::MAIN, *win]);
    let mut screen = Offscreen::new(options.size.0, options.size.1, 1.).unwrap();
    panel.frame(&mut screen, &mut app);
    panel.frame(&mut screen, &mut app);
    save(&screen, "settings");
    press_at(&mut panel, &mut screen, &mut app, 400., 72.);
    assert_eq!(app.prefs.theme, 2);
    assert!(panel.theme().is_dark());
    save(&screen, "settings-dark");
    assert_eq!(app.prefs.page, Page::Memory);
    // Dismiss the rate selector, not its parent. Arrows on the closed
    // control step through all allowed rates without a second Apply action.
    for (y, key) in [(211., Key::Up), (256., Key::Down)] {
        press_at(&mut panel, &mut screen, &mut app, 355., y);
        panel.input.push_key(Key::Escape);
        assert!(!panel.frame(&mut screen, &mut app).close_window);
        panel.input.push_key(key);
        panel.frame(&mut screen, &mut app);
    }
    assert_eq!(app.period(), Duration::from_millis(500));
    assert_eq!(app.background_period(), Duration::from_secs(10));
    panel.input.push_key(Key::Escape);
    assert!(panel.frame(&mut screen, &mut app).close_window);
}

#[test]
fn application_headers_do_not_point_to_processes() {
    let mut app = fixture();
    let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
    s.rows.truncate(20);
    s.index.retain(|_, i| *i < 20);
    s.rows[0].name = Ok("Demo".into());
    s.rows[1].name = Ok("Demo Helper".into());
    s.rows[1].threads = Err(Missing::Denied);
    s.rows[0].rss = Err(Missing::Denied);
    s.rows[1].rss = Err(Missing::Denied);
    let child = s.rows[1].key;
    let sum = s.rows[0].memory.unwrap() + s.rows[1].memory.unwrap();
    app.index.mock(&s.rows[0], 7, "Demo", None);
    app.index.mock(&s.rows[1], 7, "Demo", Some("渲染进程"));
    app.index.mock(&s.rows[2], 7, "Demo", None); // different user
    app.index.mock(&s.rows[3], 8, "Demo", None); // different bundle
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(1120., 760., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.input.push_shortcut(Shortcut::command('9'));
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    assert!(app.prefs.apps && !app.prefs.tree);
    assert_eq!(app.apps.len(&app.view), 19);
    let group = app.apps.header(0).unwrap();
    assert_eq!(group.count, 2);
    assert_eq!(group.total.memory, Ok(sum));
    assert!(group.partial(Column::Threads));
    assert_eq!(group.total.threads, Ok(23));
    assert!(group.total.rss.is_err());
    assert_eq!(app.apps.key(&app.view, 0), None);
    assert!(!app.apps.visible(&app.view).contains(&child));
    ctx.input.pointer = Some((style::CONTENT_INSET + 10., 78.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut screen, &mut app);
    ctx.input.down = false;
    ctx.input.released = true;
    assert!(ctx.frame(&mut screen, &mut app).open_windows.is_empty());
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected, None);
    assert_eq!(app.apps.len(&app.view), 21);
    assert!(app.apps.visible(&app.view).contains(&child));
    save(&screen, "apps");
    ctx.input.push_key(Key::Right);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected.unwrap().pid, 3001);
    ctx.input.push_key(Key::Left);
    ctx.frame(&mut screen, &mut app);
    assert_eq!(app.view.selected, None);
    app.query = "3002".into();
    for page in Page::ALL {
        app.switch_page(page);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.apps.header(0).unwrap().total.memory, Ok(sum));
        assert_eq!(app.apps.visible(&app.view), &[child]);
        assert_eq!(app.view.first_match, Some(child));
    }
    ctx.input.push_shortcut(Shortcut::command('3'));
    ctx.frame(&mut screen, &mut app);
    assert!(!app.prefs.apps && app.prefs.tree);
    assert_eq!(app.view.keys.len(), 2);
}

#[test]
fn command_hits_are_instance_specific_and_keep_tree_context() {
    let app = fixture();
    let s = app.snapshot.as_ref().unwrap();
    let mut view = View::default();
    view.set_tree(true);
    let key = s.rows[21].key;
    view.set_command_hits(Some([key].into()));
    view.refresh(s, "cmd:port", None, Column::Pid, false);
    assert_eq!(view.first_match, Some(key));
    assert_eq!(view.matches, 1);
    assert_eq!(view.keys.len(), 3);
    view.set_command_hits(Some(
        [ProcessKey {
            start: Start::Mach(4444),
            ..key
        }]
        .into(),
    ));
    view.refresh(s, "cmd:port", None, Column::Pid, false);
    assert!(view.keys.is_empty());
    view.set_command_hits(None);
    view.refresh(s, "3022", None, Column::Pid, false);
    assert_eq!(view.first_match, Some(key));
}

#[test]
fn command_and_directory_search_read_only_owned_child_and_forget_matches() {
    use std::time::Instant;
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            "printf ready; read line",
            "pulse-fixture",
            "Example-Worker.js",
            "--port",
            "2000",
        ])
        .env_clear()
        .env("PRIVATE", "only-in-environment")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0; 5];
    child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
    let mut raw = pulse_macos::Mac::default().read(1);
    raw.rows
        .as_mut()
        .unwrap()
        .retain(|p| p.key.pid == child.id() as i32);
    let snapshot = Snapshot::derive(
        1,
        Instant::now(),
        SystemTime::now(),
        raw,
        None,
        Duration::from_secs(1),
    )
    .unwrap();
    let mut app = Pulse {
        snapshot: Some(Arc::new(snapshot)),
        uid: pulse_macos::my_uid(),
        paused: true,
        monitor: Some(Monitor::start(pulse_macos::Mac::default, || {})),
        ..Pulse::default()
    };
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let key = app.snapshot.as_ref().unwrap().rows[0].key;
    assert_eq!(
        pulse_macos::working_directory(key).as_deref(),
        Ok(cwd.to_str().unwrap())
    );
    assert!(
        pulse_macos::working_directory(ProcessKey {
            session: key.session.wrapping_add(1),
            ..key
        })
        .is_err()
    );
    let prefix = format!("cwd:{}", cwd.display());
    let parent = format!("cwd:{}", cwd.parent().unwrap().display());
    let sibling = format!("{prefix}-other");
    let mut short = prefix.clone();
    short.pop();
    for (query, expected) in [
        ("worker.js", 0),
        ("cwd:", 0),
        ("cwd:/", 0),
        (prefix.as_str(), 1),
        (parent.as_str(), 1),
        (sibling.as_str(), 0),
        (short.as_str(), 0),
        ("cmd:", 0),
        ("cmd:example-WORKER.js --port 2000", 1),
        ("cmd:only-in-environment", 0),
        ("", 1),
    ] {
        app.query = query.into();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            ctx.frame(&mut screen, &mut app);
            if !app.index.busy() {
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(app.view.matches, expected, "{query}");
        if query.starts_with("cwd:") && index::valid_root(&query[4..]) {
            assert_eq!(app.index.coverage, Some((1, 1)));
            assert_eq!(app.index.project_totals.unwrap().members, expected);
        } else {
            assert!(app.index.project_totals.is_none_or(|t| t.members == 0));
        }
        if query.starts_with("cmd:") && query.len() > 4 {
            assert_eq!(app.index.coverage, Some((1, 1)));
        }
    }
    assert_eq!(app.index.coverage, None);
    drop(child.stdin.take());
    child.wait().unwrap();
}

#[test]
fn connection_secondary_click_reveals_the_hit_in_a_folded_tree() {
    let mut app = fixture();
    app.prefs.tree = true;
    let mut ctx = Context::new(style::theme(false));
    let mut screen = Offscreen::new(1120., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    app.view.toggle_branch(0);
    ctx.frame(&mut screen, &mut app);
    assert!(!app.view.keys.iter().any(|k| k.pid == 3002));
    app.show_connections();
    app.connections.as_mut().unwrap().query = "5173".into();
    ctx.frame(&mut screen, &mut app);
    ctx.input.pointer = Some((170., 82.));
    ctx.input.secondary = true;
    ctx.frame(&mut screen, &mut app);
    let hit = app.connections.as_ref().unwrap().menu_target.unwrap();
    assert_eq!(hit.key.pid, 3002);
    assert!(app.menu);
    app.connection_action(pulse_macos::toolbar::ConnectionAction::Reveal);
    ctx.frame(&mut screen, &mut app);
    assert!(app.connections.is_none());
    assert!(app.view.keys.contains(&hit.key));
    assert_eq!(app.view.selected, Some(hit.key));
}

#[test]
fn connections_tab_filter_and_inspector() {
    for (width, dark) in [(860., false), (1120., true), (1280., false)] {
        let mut app = fixture();
        app.query = "node".into();
        let mut theme = style::theme(dark);
        theme.motion = 0.;
        let mut ctx = Context::new(theme);
        ctx.set_title_bar_insets(cpui::TitleBarInsets::new(90., 0., 32.));
        let mut screen = Offscreen::new(width, 560., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        ctx.frame(&mut screen, &mut app);
        let x = width * 0.5 + (width - 550.).clamp(310., 334.) * 5. / 12.;
        press_at(&mut ctx, &mut screen, &mut app, x, 21.);
        assert!(app.connections.is_some());
        save(&screen, &format!("connections-{width}"));
        let filter = if width == 860. { 604. } else { width - 331. };
        press_at(&mut ctx, &mut screen, &mut app, filter, 21.);
        assert!(app.connections.as_ref().unwrap().listeners());
        ctx.input.push_shortcut(Shortcut::command('f'));
        ctx.frame(&mut screen, &mut app);
        ctx.input.text = "8080".into();
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.connections.as_ref().unwrap().query, "8080");
        assert_eq!(app.query, "node");
        press_at(&mut ctx, &mut screen, &mut app, 80., 78.);
        press_at(&mut ctx, &mut screen, &mut app, 80., 78.);
        assert_eq!(app.details.as_ref().unwrap().key().unwrap().pid, 3001);
        assert!(app.view.selected.is_none());
        app.switch_page(Page::Cpu);
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.query, "node");
    }
}

#[test]
fn inspector_subtree_ignores_list_search_and_rechecks_account_scope() {
    use cpui::Window;
    let mut app = fixture();
    app.paused = true;
    app.query = "3001".into();
    let mut main = Context::new(style::theme(false));
    let mut list = Offscreen::new(860., 560., 1.).unwrap();
    main.frame(&mut list, &mut app);
    assert_eq!(app.view.keys.len(), 1);
    app.view.selected = Some(app.view.keys[0]);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    let mut info = Context::new(style::theme(false));
    info.set_windows(detail::window(), &[Window::MAIN, detail::window()]);
    let mut panel = Offscreen::new(detail::SIZE.0, detail::SIZE.1, 1.).unwrap();
    info.frame(&mut panel, &mut app);
    save(&panel, "subtree");
    assert_eq!(app.details.as_ref().unwrap().member_count(), Some(2));
    let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
    s.rows[1].uid = Ok(502);
    app.mine = true;
    info.frame(&mut panel, &mut app);
    assert_eq!(app.details.as_ref().unwrap().member_count(), Some(1));
    save(&panel, "inspector-single");
    app.error = Some(Missing::Failed);
    info.frame(&mut panel, &mut app);
    save(&panel, "inspector-unavailable");
    app.error = None;
    app.mine = false;
    info.frame(&mut panel, &mut app);
    assert_eq!(app.details.as_ref().unwrap().member_count(), Some(2));
}
