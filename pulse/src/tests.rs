use super::fixture::fixture;
use super::*;
use cpui::{Context, Offscreen, Theme};

fn save(screen: &Offscreen, name: &str) {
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
    app.view.selected = Some(second);
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 35.), Some(first.pid.to_string()));
    assert_eq!(
        click(&mut app, 34., 237.).as_deref(),
        Some("/opt/example/bin/node")
    );
    assert_eq!(click(&mut app, 34., 288.), None);
    click(&mut app, 84., 288.);
    let command = "node '/opt/example/Local Tools/worker.js' --stdio '--api-key=demo-only'";
    assert_eq!(click(&mut app, 34., 288.).as_deref(), Some(command));
    app.query = second.pid.to_string();
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 35.), None);
    assert_eq!(click(&mut app, 34., 288.), None);
    main.input.push_shortcut(Shortcut::command('i'));
    let frame = main.frame(&mut list, &mut app);
    assert_eq!(frame.open_windows[0].0, detail::window());
    assert_eq!(click(&mut app, 34., 35.), Some(second.pid.to_string()));
    assert_eq!(click(&mut app, 34., 288.), None);
    click(&mut app, 84., 388.);
    assert_eq!(
        click(&mut app, 34., 388.).as_deref(),
        Some("node launcher.js '--port=1234'")
    );
    assert_eq!(click(&mut app, 34., 288.), None);
    click(&mut app, 84., 288.);
    assert_eq!(click(&mut app, 34., 288.).as_deref(), Some(command));
    click(&mut app, 84., 288.);
    assert_eq!(click(&mut app, 34., 288.), None);
    click(&mut app, 84., 288.);
    // Reopening on another target must conceal both commands again, even
    // without an intervening filtered or stale frame. The synthetic launch
    // line starts with the fixture name; make it wider than the viewport.
    app.query.clear();
    let long = "x".repeat(2048);
    Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().rows[0].name = Ok(long.clone());
    main.frame(&mut list, &mut app);
    app.view.selected = Some(first);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 288.), None);
    click(&mut app, 84., 288.);
    assert_eq!(
        click(&mut app, 34., 288.),
        Some(command.replacen("node", &long, 1))
    );
    Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap().rows[0].name = Ok("node".into());
    app.view.selected = Some(second);
    main.input.push_shortcut(Shortcut::command('i'));
    main.frame(&mut list, &mut app);
    assert_eq!(click(&mut app, 34., 388.), None);
    click(&mut app, 84., 388.);
    click(&mut app, 84., 288.);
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
        rx.recv_timeout(Duration::from_secs(6)).unwrap();
        app.collect();
        app.snapshot.as_ref().unwrap().generation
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
            6
        );
    }
    let overview = json!({"name":"get_overview"});
    let list = json!({"name":"list_processes","arguments":{"limit":1}});
    let sample = send(0, "tools/call", list.clone());
    let row = &sample["structuredContent"]["data"]["processes"][0];
    assert_eq!(row["pid"], std::process::id());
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
    let identity = json!({"name":"get_process","arguments":{"process_ref":row["process_ref"],"include":["identity","memory_growth"]}});
    let r = send(1, "tools/call", identity);
    assert!(r["structuredContent"]["data"]["identity"]["signature"].is_object());
    assert_eq!(
        r["structuredContent"]["data"]["memory_growth"]["status"],
        "warming_up"
    );
    app.switch_page(Page::Network);
    app.enter_background();
    assert!(!app.network.load(std::sync::atomic::Ordering::Relaxed));
    let generation = tick(&mut app);
    let r = send(1, "tools/call", details.clone());
    let s = &r["structuredContent"];
    assert_eq!(s["generation"], generation);
    assert_eq!(s["configured_interval_ms"], 1000);
    assert!(s["interval_ms"].is_number() && s["data"]["cpu_percent"].is_number());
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
    assert_eq!(
        send(1, "tools/call", breakdown)["structuredContent"]["data"]["cached"],
        true
    );
    app.switch_page(Page::Cpu);
    app.leave_background();
    tick(&mut app);
    app.paused = true;
    app.schedule();
    let r = send(0, "tools/call", list.clone());
    assert_eq!(r["structuredContent"]["status"], "paused");
    assert!(r["structuredContent"].get("data").is_none());
    app.paused = false;
    app.schedule();
    tick(&mut app);
    app.enter_background();
    app.set_mcp(false);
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

fn press_at(ctx: &mut Context, screen: &mut Offscreen, app: &mut Pulse, x: f32, y: f32) {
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
fn integrated_bar_keeps_hits_clear_of_window_buttons_and_handles_search() {
    let mut app = fixture();
    let mut ctx = Context::new(style::theme(false));
    ctx.set_title_bar_insets(cpui::TitleBarInsets::new(90., 0., 32.));
    let mut screen = Offscreen::new(860., 560., 1.).unwrap();
    ctx.frame(&mut screen, &mut app);
    ctx.frame(&mut screen, &mut app);
    for (i, page) in Page::ALL.into_iter().enumerate() {
        press_at(&mut ctx, &mut screen, &mut app, 320. + i as f32 * 55., 21.);
        assert_eq!(app.prefs.page, page);
    }
    press_at(&mut ctx, &mut screen, &mut app, 120., 21.);
    assert!(app.mine);
    press_at(&mut ctx, &mut screen, &mut app, 120., 21.);
    press_at(&mut ctx, &mut screen, &mut app, 230., 21.);
    assert!(app.prefs.tree);
    press_at(&mut ctx, &mut screen, &mut app, 260., 21.);
    assert!(app.paused);
    press_at(&mut ctx, &mut screen, &mut app, 260., 21.);
    assert!(!app.paused);
    press_at(&mut ctx, &mut screen, &mut app, 740., 21.);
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
