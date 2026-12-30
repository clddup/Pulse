use pulse_core::*;
use std::time::{Duration, Instant, SystemTime};
const SECOND: Duration = Duration::from_secs(1);
fn p(pid: i32, ns: u64) -> Process {
    Process {
        resources: Resources::default(),
        key: ProcessKey {
            session: 1,
            pid,
            start: Start::Mach(10),
        },
        at: Instant::now(),
        name: Ok("Node42".into()),
        uid: Ok(501),
        ppid: Ok(1),
        started: Ok(10),
        cpu_ns: Ok(ns),
        cpu: Err(Missing::Baseline),
        memory: Ok(1024),
        rss: Ok(256),
        threads: Ok(1),
    }
}
fn raw(rows: Field<Vec<Process>>) -> Raw {
    Raw {
        resources: SystemResources::default(),
        rows,
        ticks: Ok(vec![[20, 5, 15, 60]]),
        total: Ok(1024),
        pages: Err(Missing::Failed),
        swap: Err(Missing::Denied),
    }
}
fn sample(prev: Option<&Snapshot>, delay: u32, mut rows: Vec<Process>) -> Snapshot {
    let at = prev.map_or_else(Instant::now, |s| s.begin + SECOND * delay);
    let wall = prev.map_or_else(SystemTime::now, |s| s.wall + SECOND * delay);
    for p in &mut rows {
        p.at = at;
    }
    Snapshot::derive(
        prev.map_or(1, |s| s.generation + 1),
        at,
        wall,
        raw(Ok(rows)),
        prev,
        SECOND,
    )
    .unwrap()
}
#[test]
fn readings_are_per_snapshot_and_distinguish_missing_from_zero() {
    let mut row = p(21, 0);
    row.threads = Ok(0);
    row.resources.network = Traffic::sample([0, 0], 1);
    row.resources.energy_nj = Ok(42);
    let mut denied = p(22, 0);
    denied.threads = Err(Missing::Denied);
    let first = sample(None, 1, vec![row.clone(), denied.clone()]);
    assert_eq!(first.readable_power(), (None, 0));
    assert_eq!(first.readable_threads(), Some(0));
    assert_eq!(first.readable_network_count(), 1);

    row.threads = Ok(7);
    let next = sample(Some(&first), 1, vec![row, denied.clone()]);
    let trend = TrendSample::new(&next, SECOND, SECOND);
    assert_eq!((trend.power_mw, trend.power_readable), (Some(0.), 1));
    assert_eq!(next.readable_threads(), Some(7));
    assert_eq!(first.readable_threads(), Some(0));
    for s in [next.system_only(), sample(Some(&next), 1, vec![denied])] {
        assert_eq!(s.readable_power(), (None, 0));
        assert_eq!(s.readable_threads(), None);
        assert_eq!(s.readable_network_count(), 0);
    }
}

#[test]
fn growth_keeps_existing_identities_and_only_fills_vacancies() {
    let mut growth = Growth::default();
    let mut s = sample(None, 0, (1..=513).rev().map(|pid| p(pid, 0)).collect());
    let waiting = s.rows[0].key; // loses the initial tie on PID
    let first = s.rows[512].key;
    let retained = s.rows[1].key;
    for _ in 0..GROWTH_SAMPLES {
        growth.observe(&s, 501);
        s.rows[0].memory = Ok(u64::MAX);
        s.begin += SECOND * 60;
    }
    assert!(growth.summary(waiting).is_none());
    assert!(growth.summary(first).is_some());
    assert!(growth.summary(retained).is_some());

    // A new image at the same PID must not inherit a full window.
    let mut replacement = p(first.pid, 0);
    replacement.key.start = Start::Mach(11);
    let new_key = replacement.key;
    s.rows[512] = replacement;
    s = sample(Some(&s), 0, s.rows.clone());
    growth.observe(&s, 501);
    assert!(growth.summary(first).is_none());
    assert!(growth.summary(new_key).is_none());
    assert!(growth.summary(retained).is_some());
    assert!(growth.summary(waiting).is_none());
    for _ in 1..GROWTH_SAMPLES {
        s.begin += SECOND * 60;
        growth.observe(&s, 501);
    }
    assert!(growth.summary(waiting).is_some());
    assert!(growth.summary(new_key).is_none());
    s.begin += SECOND * 91;
    growth.observe(&s, 501);
    assert!(growth.summary(waiting).is_none());
}

#[test]
fn growth_summary_distinguishes_a_recovered_peak_from_flat_memory() {
    let mut growth = Growth::default();
    let mut s = sample(None, 0, vec![p(21, 0)]);
    let key = s.rows[0].key;
    for bytes in [120, 130, 130, 90, 100, 80, 80, 160, 120, 125, 120] {
        assert!(growth.summary(key).is_none());
        s.begin += SECOND * 60;
        s.rows[0].memory = Ok(bytes);
        growth.observe(&s, 501);
    }
    let e = growth.summary(key).unwrap();
    assert_eq!((e.first_bytes, e.last_bytes, e.delta_bytes), (120, 120, 0));
    assert_eq!((e.min_bytes, e.max_bytes), (80, 160));
    assert_eq!((e.increases, e.decreases), (4, 4));
    assert!(!e.sustained);

    // Rolling the window drops the first increase and adds one decrease.
    s.begin += SECOND * 60;
    s.rows[0].memory = Ok(70);
    growth.observe(&s, 501);
    let e = growth.summary(key).unwrap();
    assert_eq!((e.first_bytes, e.last_bytes, e.delta_bytes), (130, 70, -60));
    assert_eq!((e.min_bytes, e.max_bytes), (70, 160));
    assert_eq!((e.increases, e.decreases), (3, 5));
}

#[test]
fn resource_rates_require_continuity_and_matching_identity() {
    let mut row = p(45, 0);
    row.resources.disk = Traffic::sample([100, 200], 1);
    row.resources.network = Traffic::sample([400, 500], 1);
    row.resources.energy_nj = Ok(1_000_000);
    row.resources.wakeups = Ok(50);
    let first = sample(None, 1, vec![row.clone()]);
    assert_eq!(first.rows[0].resources.power_mw, Err(Missing::Baseline));
    row.resources.disk = Traffic::sample([700, 900], 1);
    row.resources.network = Traffic::sample([300, 520], 1);
    row.resources.energy_nj = Ok(2_001_000_000);
    row.resources.wakeups = Ok(56);
    let second = sample(Some(&first), 2, vec![row.clone()]);
    let r = second.rows[0].resources;
    assert_eq!(r.disk.rate, [Ok(300.), Ok(350.)]);
    assert_eq!(r.network.rate, [Err(Missing::Baseline), Ok(10.)]);
    assert_eq!(r.power_mw, Ok(1000.));
    assert_eq!(r.wakes_per_sec, Ok(3.));
    row.resources.network.source = 2;
    let third = sample(Some(&second), 1, vec![row.clone()]);
    assert_eq!(
        third.rows[0].resources.network.rate,
        [Err(Missing::Baseline); 2]
    );
    assert_eq!(third.rows[0].resources.disk.rate, [Ok(0.); 2]);
    let gap = sample(Some(&third), 5, vec![row.clone()]);
    assert_eq!(gap.rows[0].resources.disk.rate, [Err(Missing::Baseline); 2]);
    row.key.start = Start::Mach(11);
    let reused = sample(Some(&third), 1, vec![row]);
    assert_eq!(reused.rows[0].resources.power_mw, Err(Missing::Baseline));
    assert_eq!(
        reused.rows[0].resources.network.rate,
        [Err(Missing::Baseline); 2]
    );
}
#[test]
fn cpu_and_discontinuities() {
    let load1 = load(&vec![[0; 4]], &vec![[20, 5, 15, 60]]).unwrap();
    assert_eq!(
        (load1.user, load1.system, load1.idle, load1.busy()),
        (25., 15., 60., 40.)
    );
    assert!(load(&vec![[1; 4]], &vec![[0; 4]]).is_err());
    assert!(load(&vec![], &vec![]).is_err());
    let a = sample(None, 0, vec![p(1, 10)]);
    assert_eq!(a.rows[0].cpu, Err(Missing::Baseline));
    let b = sample(Some(&a), 2, vec![p(1, 10 + 2_400_000_000 + 600_000_000)]);
    assert_eq!(b.rows[0].cpu, Ok(150.));
    for (dt, ns) in [(0, 12), (1, 5), (4, 100)] {
        assert_eq!(
            sample(Some(&a), dt, vec![p(1, ns)]).rows[0].cpu,
            Err(Missing::Baseline)
        );
    }
    let resumed = Snapshot::derive(
        3,
        b.begin + SECOND,
        b.wall + SECOND * 60,
        raw(Ok(vec![p(1, 9999)])),
        Some(&b),
        SECOND,
    )
    .unwrap();
    assert_eq!(resumed.rows[0].cpu, Err(Missing::Baseline));
}
#[test]
fn units_and_bad_pages() {
    for size in [4096, 16384] {
        let pages = Pages {
            internal: 10,
            purgeable: 3,
            wired: 4,
            compressed: 3,
            size,
        };
        assert_eq!(pages.used(), Ok(14 * size));
        assert_eq!(
            Pages {
                internal: 1,
                ..pages
            }
            .used(),
            Err(Missing::Failed)
        );
        assert!(pages.bytes(u64::MAX).is_err());
    }
}
#[test]
fn search_keeps_unicode_and_ascii_substrings() {
    let mut a = p(1, 0);
    a.name = Ok("PulseHelper".into());
    let mut b = p(2, 0);
    b.name = Ok("进程ÄBC".into());
    let s = sample(None, 0, vec![a, b]);
    let mut view = View::default();
    for (query, expected) in [
        (" uLSe ", 1),
        ("进程äb", 1),
        ("bC", 1),
        ("pules", 0),
        ("   ", 2),
    ] {
        view.refresh(&s, query, None, Column::Pid, false);
        assert_eq!(view.matches, expected);
    }
}

#[test]
fn order_search_filter_and_reuse() {
    let mut hidden = p(42, 90);
    hidden.uid = Ok(0);
    hidden.memory = Err(Missing::Denied);
    let a = sample(None, 0, vec![hidden.clone(), p(2, 1), p(1, 2)]);
    assert_eq!(a.rows[0].rss, Ok(256));
    assert_eq!(a.partial, 1);
    let mut view = View::default();
    for desc in [true, false] {
        view.refresh(&a, "  nOdE  ", None, Column::Memory, desc);
        assert_eq!(
            view.keys.iter().map(|k| k.pid).collect::<Vec<_>>(),
            [1, 2, 42]
        );
    }
    view.refresh(&a, "42", None, Column::Memory, true);
    assert_eq!(view.keys[0].pid, 42);
    assert_eq!(view.keys.len(), 3);
    view.selected = Some(hidden.key);
    view.refresh(&a, "", Some(501), Column::Pid, true);
    assert_eq!(view.selected, None);
    view.selected = Some(hidden.key);
    view.refresh(&a, "", None, Column::Pid, true);
    assert_eq!(view.selected, Some(hidden.key));
    hidden.key.start = Start::Mach(11);
    let b = sample(Some(&a), 1, vec![hidden]);
    view.refresh(&b, "", None, Column::Pid, true);
    assert_eq!(view.selected, None);
    assert_eq!(b.rows[0].cpu, Err(Missing::Baseline));
}
#[test]
fn late_sample_ignored_on_pause_and_resume() {
    use std::sync::mpsc::*;
    struct Block(Sender<u64>, Receiver<()>);
    impl Source for Block {
        fn read_system(&mut self) -> Raw {
            unreachable!()
        }
        fn read(&mut self, n: u64) -> Raw {
            self.0.send(n).unwrap();
            self.1.recv().unwrap();
            raw(if n == 2 {
                Err(Missing::Denied)
            } else {
                Ok(vec![p(1, n)])
            })
        }
    }
    let (a, b) = channel();
    let (c, d) = channel();
    let (e, f) = channel();
    let mut m = Monitor::start(move || Block(a, d), move || e.send(()).unwrap());
    for n in 1..=3 {
        m.set(Some(SECOND * 60));
        assert_eq!(b.recv_timeout(SECOND).unwrap(), n);
        if n == 1 {
            m.set(None);
        }
        c.send(()).unwrap();
        f.recv_timeout(SECOND).unwrap();
        match n {
            1 => assert!(m.take().is_none()),
            2 => assert_eq!(m.take().unwrap().data.err(), Some(Missing::Denied)),
            _ => assert_eq!(
                m.take().unwrap().data.unwrap().rows[0].cpu,
                Err(Missing::Baseline)
            ),
        }
    }
}

#[test]
fn retime_preserves_inflight_counters_and_menu_samples() {
    use std::sync::mpsc;
    struct Gated(mpsc::Sender<u64>, mpsc::Receiver<()>);
    impl Source for Gated {
        fn read_system(&mut self) -> Raw {
            unreachable!()
        }
        fn read(&mut self, n: u64) -> Raw {
            self.0.send(n).unwrap();
            self.1.recv_timeout(SECOND * 3).unwrap();
            let mut process = p(101, n * 1_000_000);
            process.resources.energy_nj = Ok(n * 500_000);
            let mut batch = raw(Ok(vec![process]));
            batch.ticks = Ok(vec![[20, 5, 15, 60].map(|v| v * n as u32)]);
            batch.resources.disk = Traffic::sample([n, n], 1);
            batch.resources.network = Traffic::sample([n, n], 2);
            batch
        }
    }
    let (started, reads) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (wake, notifications) = mpsc::channel();
    let mut m = Monitor::start(move || Gated(started, gate), move || wake.send(()).unwrap());
    let (publish, independent) = mpsc::channel();
    let _subscription = m.subscribe(move |r| {
        if let Some(s) = &r.snapshot {
            publish.send(s.clone()).unwrap();
        }
    });
    let fast = Duration::from_millis(100);
    m.set(Some(5 * SECOND));
    assert_eq!(reads.recv_timeout(SECOND).unwrap(), 1);
    m.retime(fast);
    release.send(()).unwrap();
    assert_eq!(reads.recv_timeout(SECOND).unwrap(), 2);
    release.send(()).unwrap();
    // Wait for two published batches without consuming either.
    assert_eq!(reads.recv_timeout(SECOND).unwrap(), 3);
    // No GUI take or extra source read is needed to get either snapshot.
    assert_eq!(independent.try_recv().unwrap().generation, 1);
    let second = independent.try_recv().unwrap();
    assert_eq!(second.generation, 2);
    let update = m.take().unwrap();
    assert_eq!(notifications.try_iter().count(), 1);
    assert_eq!(update.trends.len(), 2);
    assert_eq!(update.trends[0].period, 5 * SECOND);
    let point = &update.trends[1];
    assert_eq!(point.period, fast);
    assert_eq!(point.cpu.unwrap().busy(), 40.);
    assert!(point.disk[0].unwrap() > 0. && point.network[1].unwrap() > 0.);
    assert!(point.power_mw.unwrap() > 0.);
    let s = update.data.unwrap();
    assert!(std::sync::Arc::ptr_eq(&second, &s));
    assert!(s.rows[0].cpu.unwrap() > 0.);
    assert!(
        s.wall.duration_since(update.trends[0].wall).unwrap() >= fast - Duration::from_millis(5)
    );
    m.set(None);
    m.retime(fast);
    release.send(()).unwrap();
    notifications.recv_timeout(SECOND).unwrap();
    assert!(independent.try_recv().is_err());
    assert!(m.take().is_none());
    assert!(reads.recv_timeout(fast * 2).is_err());
}

#[test]
fn subscribers_replay_and_handoff_without_a_gui_baseline() {
    use std::sync::{Arc, mpsc};
    struct Meter;
    impl Source for Meter {
        fn read_system(&mut self) -> Raw {
            raw(Ok(Vec::new()))
        }
        fn read(&mut self, n: u64) -> Raw {
            raw(Ok(vec![p(101, n * 1_000_000)]))
        }
    }
    let (wake, rx) = mpsc::channel();
    let mut m = Monitor::start(
        || Meter,
        move || {
            let _ = wake.send(());
        },
    );
    m.set(Some(5 * SECOND));
    rx.recv_timeout(SECOND).unwrap();
    let (tx, observations) = mpsc::channel();
    let subscription = m.subscribe(move |r| {
        tx.send((r.paused, r.snapshot.clone())).unwrap();
    });
    let first = observations.try_recv().unwrap().1.unwrap();
    // No take(): the core, not the GUI, supplies the last accepted counters.
    m.resident(Duration::from_millis(200), false);
    assert!(Arc::ptr_eq(
        &observations.try_recv().unwrap().1.unwrap(),
        &first
    ));
    rx.recv_timeout(SECOND).unwrap();
    let next = observations.try_recv().unwrap().1.unwrap();
    assert!(next.rows[0].cpu.is_ok());
    assert!(Arc::ptr_eq(&next, &m.take().unwrap().data.unwrap()));
    m.background(5 * SECOND, None);
    assert!(observations.try_recv().unwrap().1.is_none());
    m.reopen(5 * SECOND, None);
    assert!(observations.try_recv().unwrap().1.is_none());
    rx.recv_timeout(SECOND).unwrap();
    let reopened = observations.try_recv().unwrap().1.unwrap();
    assert_eq!(reopened.rows[0].cpu, Err(Missing::Baseline));
    m.set(None);
    assert!(matches!(observations.try_recv(), Ok((true, None))));
    drop(subscription);
    m.set(Some(SECOND));
    assert!(matches!(
        observations.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn window_handoff_keeps_ticks_but_rebuilds_process_deltas() {
    use std::sync::mpsc;
    struct Meter(u32);
    impl Source for Meter {
        fn read_system(&mut self) -> Raw {
            self.0 += 1;
            let mut result = raw(Ok(Vec::new()));
            result.ticks = Ok(vec![[20, 5, 15, 60].map(|n| n * self.0)]);
            result
        }
        fn read(&mut self, generation: u64) -> Raw {
            let mut result = self.read_system();
            result.rows = Ok(vec![p(101, generation * 1_000_000)]);
            result
        }
    }
    let (tx, rx) = mpsc::channel();
    let mut m = Monitor::start(
        || Meter(0),
        move || {
            let _ = tx.send(());
        },
    );
    let next = |m: &Monitor| {
        rx.recv_timeout(SECOND * 2).unwrap();
        m.take().unwrap().data.unwrap()
    };
    m.set(Some(SECOND));
    let first = next(&m);
    assert_eq!(first.rows.len(), 1);
    let mut prior = first.system_only();
    let slow = SECOND * 30;
    prior.begin -= slow;
    prior.wall -= slow;
    m.background(slow, Some((&prior, SECOND)));
    let background = next(&m);
    assert!(background.rows.is_empty() && background.index.is_empty());
    assert_eq!(background.cpu.unwrap().busy(), 40.);
    // A 24 s gap is valid after a 30 s background interval, but not normally
    // at the 1 s foreground cadence.
    let mut prior = background.system_only();
    prior.begin -= SECOND * 24;
    prior.wall -= SECOND * 24;
    m.reopen(SECOND, Some((&prior, slow)));
    let resumed = next(&m);
    assert_eq!(resumed.cpu.unwrap().busy(), 40.);
    assert_eq!(resumed.rows[0].cpu, Err(Missing::Baseline));
    let warm = next(&m);
    assert!(warm.rows[0].cpu.unwrap() > 0.);
    assert!(warm.begin.duration_since(resumed.begin) < SECOND);
    assert_eq!(warm.generation, first.generation + 3);
    let mut old = warm.system_only();
    old.begin -= SECOND * 20;
    old.wall -= SECOND * 20;
    m.reopen(SECOND, Some((&old, SECOND * 5)));
    assert_eq!(next(&m).cpu.unwrap_err(), Missing::Baseline);

    // Changing the rate while the worker is asleep must replace its deadline.
    let prior = next(&m);
    m.background(slow, Some((&prior, SECOND)));
    assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
    m.background(SECOND, Some((&prior, slow)));
    let fast = next(&m);
    assert!(fast.rows.is_empty() && fast.cpu.is_ok());
    assert!(fast.begin.duration_since(prior.begin) >= SECOND);
    let again = next(&m);
    assert!(again.rows.is_empty() && again.cpu.is_ok());
}

#[test]
fn protected_targets_and_unverified_owners_are_never_eligible() {
    use pulse_core::confirmation::eligible;
    let mut row = p(1234567, 7);
    for pid in [-1, 0, 1, std::process::id() as i32] {
        row.key.pid = pid;
        assert_eq!(eligible(&row, 501), Err(Missing::Denied));
    }
    row.key.pid = 1234567;
    for name in [
        "Dock",
        "Finder",
        "SystemUIServer",
        "WindowServer",
        "loginwindow",
    ] {
        row.name = Ok(name.into());
        assert_eq!(eligible(&row, 501), Err(Missing::Denied));
    }
    row.name = Ok("worker".into());
    for uid in [Ok(0), Ok(502), Err(Missing::Denied)] {
        row.uid = uid;
        assert_eq!(eligible(&row, 501), Err(Missing::Denied));
        assert_eq!(eligible(&row, 0), Err(Missing::Denied));
    }
}

#[test]
fn confirmation_is_single_use_and_never_tracks_reuse() {
    use pulse_core::confirmation::*;
    struct Mock(Process, bool, usize);
    impl BoundTarget for Mock {
        fn inspect(&self) -> Field<Process> {
            Ok(self.0.clone())
        }
        fn protected(&self) -> bool {
            self.1
        }
        fn request(&mut self) -> Field<()> {
            self.2 += 1;
            Ok(())
        }
    }
    let process = p(1234567, 7);
    let mut target = Mock(process.clone(), false, 0);
    let mut gate = Confirmation::default();
    let id = gate.prepare(&process, 501).unwrap();
    gate.cancel();
    assert_eq!(gate.confirm(id, 501, true, &mut target), Outcome::Cancelled);
    let id = gate.prepare(&process, 501).unwrap();
    target.0.key.start = Start::Mach(90);
    assert_eq!(
        gate.confirm(id, 501, true, &mut target),
        Outcome::Rejected(Missing::Changed)
    );
    target.0 = process.clone();
    for (uid, live, protected, e) in [
        (501, false, false, Missing::Stale),
        (500, true, false, Missing::Denied),
        (501, true, true, Missing::Denied),
    ] {
        let id = gate.prepare(&process, 501).unwrap();
        target.1 = protected;
        assert_eq!(
            gate.confirm(id, uid, live, &mut target),
            Outcome::Rejected(e)
        );
    }
    assert_eq!(target.2, 0);
    target.1 = false;
    let id = gate.prepare(&process, 501).unwrap();
    assert_eq!(gate.confirm(id, 501, true, &mut target), Outcome::Sent);
    assert_eq!(gate.confirm(id, 501, true, &mut target), Outcome::Cancelled);
    assert_eq!(
        Confirmation::recheck(process.key, &target),
        Outcome::Running
    );
    assert_eq!(target.2, 1);
}

fn child(pid: i32, ppid: u32, start: u64) -> Process {
    let mut row = p(pid, 1);
    row.key.start = Start::Mach(start);
    row.started = Ok(start);
    row.ppid = Ok(ppid);
    row.name = Ok("node".into());
    row
}

#[test]
fn tree_sorts_siblings_searches_paths_and_keeps_fold_state_by_identity() {
    let mut root = child(5, 1, 10);
    root.name = Ok("Terminal".into());
    let rows = vec![
        child(7, 6, 13),
        child(8, 5, 12),
        child(6, 5, 11),
        root,
        child(9, 1, 10),
    ];
    let a = sample(None, 0, rows);
    let mut v = View::default();
    let pids = |v: &View| v.keys.iter().map(|k| k.pid).collect::<Vec<_>>();
    v.set_tree(true);
    v.refresh(&a, "", None, Column::Pid, true);
    assert_eq!(pids(&v), [9, 5, 8, 6, 7]);
    assert_eq!(v.tree_row(4).unwrap().depth, 2);
    v.toggle_branch(1);
    v.refresh(&a, "", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 9]);
    v.refresh(&a, "7", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 6, 7]);
    assert_eq!(v.matches, 1);
    assert!(v.tree_row(1).unwrap().context);
    assert_eq!(v.first_match.unwrap().pid, 7);
    v.refresh(&a, "NODE", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 6, 7, 8, 9]);
    assert_eq!(v.matches, 4);
    v.refresh(&a, "", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 9]);
    let b = sample(Some(&a), 1, a.rows.clone());
    v.refresh(&b, "", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 9]);
    v.set_tree(false);
    v.refresh(&b, "", None, Column::Pid, false);
    v.selected = Some(b.rows[0].key);
    v.set_tree(true);
    v.refresh(&b, "", None, Column::Pid, false);
    assert_eq!(v.selected, Some(b.rows[0].key));
    assert_eq!(pids(&v), [5, 6, 7, 8, 9]);
    v.toggle_branch(0);
    v.refresh(&b, "", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 9]);
    let c = sample(Some(&b), 1, vec![child(5, 1, 20), child(10, 5, 21)]);
    v.refresh(&c, "", None, Column::Pid, false);
    assert_eq!(pids(&v), [5, 10]);
    v.set_tree(false);
    v.refresh(&c, "", None, Column::Pid, true);
    assert_eq!(pids(&v), [10, 5]);
    assert!(v.tree_row(0).is_none());
}

#[test]
fn tree_rejects_uncertain_links_and_never_reveals_filtered_parents() {
    let mut foreign = child(2, 1, 2);
    foreign.uid = Ok(0);
    let mut hidden = child(3, 2, 3);
    hidden.started = Err(Missing::Denied);
    let mut unknown = child(13, 2, 12);
    unknown.key.start = Start::Temporary(1);
    let s = sample(
        None,
        0,
        vec![
            foreign,
            hidden,
            child(4, 4, 4),
            child(5, 6, 5),
            child(6, 5, 6),
            child(7, 2, 1),
            child(8, 9, 8),
            child(9, 10, 9),
            child(10, 8, 10),
            child(11, 12, 7),
            child(12, 1, 7),
            unknown,
            child(14, 2, 14),
        ],
    );
    let mut v = View::default();
    v.set_tree(true);
    v.refresh(&s, "", None, Column::Pid, false);
    assert_eq!(v.keys.len(), s.rows.len());
    for (i, key) in v.keys.iter().enumerate() {
        let row = s.get(*key).unwrap();
        assert_eq!(v.tree_row(i).unwrap().depth > 0, s.parent(row).is_some());
        if key.pid != 14 {
            assert_eq!(v.tree_row(i).unwrap().depth, 0);
        }
    }
    v.refresh(&s, "14", Some(501), Column::Pid, false);
    assert_eq!(v.keys.len(), 1);
    assert_eq!(v.tree_row(0).unwrap().depth, 0);
    assert_eq!(v.keys[0].pid, 14);
}

#[test]
fn tree_handles_deep_chains_without_recursive_walks() {
    let rows = (1..=10000)
        .map(|pid| child(pid, pid as u32 - 1, pid as u64))
        .collect();
    let s = sample(None, 0, rows);
    let mut v = View::default();
    v.set_tree(true);
    v.refresh(&s, "10000", None, Column::Pid, true);
    assert_eq!(s.subtree(s.rows[0].key, None).unwrap().members, 10000);
    assert_eq!(v.keys.len(), 10000);
    assert_eq!(v.tree_row(9999).unwrap().depth, 9999);
}

#[test]
fn subtree_counts_only_verified_links_and_preserves_coverage() {
    let root = child(30, 1, 2);
    let key = root.key;
    let mut other = child(40, 30, 3);
    other.uid = Ok(502);
    other.memory = Err(Missing::Denied);
    let mut temporary = child(42, 30, 6);
    temporary.key.start = Start::Temporary(8);
    let mut s = sample(
        None,
        1,
        vec![
            child(41, 40, 4),
            other,
            temporary,
            child(33, 30, 1),
            child(31, 30, 3),
            root,
        ],
    );
    s.rows[0].cpu = Ok(30.);
    s.rows[1].cpu = Ok(f64::NAN);
    s.rows[4].cpu = Ok(100.);
    let all = s.subtree(key, None).unwrap();
    assert_eq!((all.members, all.cpu, all.cpu_readable), (4, Some(130.), 2));
    assert_eq!((all.memory, all.memory_readable), (Some(3072), 3));
    let mine = s.subtree(key, Some(501)).unwrap();
    assert_eq!(
        (mine.members, mine.cpu, mine.threads),
        (2, Some(100.), Some(2))
    );
    assert!(s.subtree(key, Some(502)).is_none());
    assert!(s.subtree(s.rows[2].key, None).is_none());
    assert!(
        s.subtree(
            ProcessKey {
                start: Start::Mach(1),
                ..key
            },
            None
        )
        .is_none()
    );
}

#[test]
fn subtree_never_fills_missing_metrics_or_wraps_overflow() {
    let mut s = sample(
        None,
        1,
        vec![child(10, 11, 1), child(11, 10, 2), child(12, 10, 3)],
    );
    s.rows[0].memory = Ok(u64::MAX);
    let t = s.subtree(s.rows[0].key, None).unwrap();
    assert_eq!(
        (t.members, t.cpu, t.memory, t.memory_readable),
        (2, None, None, 2)
    );
    s.rows[2].cpu = Ok(0.);
    assert_eq!(s.subtree(s.rows[0].key, None).unwrap().cpu, Some(0.));
}
