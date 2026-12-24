//! Compare the two existing sampling paths in separate processes, without a UI.
use pulse_core::Monitor;
use pulse_macos::{Mac, own_memory};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

fn cpu_time() -> Duration {
    let mut t = std::mem::MaybeUninit::uninit();
    // SAFETY: clock_gettime initializes the timespec on success.
    let t = unsafe {
        assert_eq!(
            libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, t.as_mut_ptr()),
            0
        );
        t.assume_init()
    };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let period = Duration::from_secs(5);
    let (tx, rx) = mpsc::channel();
    let mut monitor = Monitor::start(Mac::default, move || {
        let _ = tx.send(());
    });
    match mode.as_str() {
        "system" => monitor.background(period, None),
        "processes" => monitor.set(Some(period)),
        _ => panic!("usage: sampling_cost system|processes"),
    }
    let next = || {
        rx.recv_timeout(period * 2).expect("sampler timeout");
        monitor.take().unwrap().data.expect("sampling failed")
    };
    // Warm up both sides of the delta and keep the last published snapshot
    // alive just as an in-memory reader would. Never print process identities.
    drop(next());
    let mut current = next();
    let mut cpu = cpu_time();
    let start = Instant::now();
    println!("mode,elapsed_s,rows,cpu_ms,footprint_mib");
    for _ in 0..12 {
        let previous = current.generation;
        current = next();
        assert_eq!(current.generation, previous + 1);
        assert_eq!(current.rows.is_empty(), mode == "system");
        let now = cpu_time();
        let (footprint, _) = own_memory().unwrap();
        println!(
            "{mode},{:.3},{},{:.3},{:.3}",
            start.elapsed().as_secs_f64(),
            current.rows.len(),
            (now - cpu).as_secs_f64() * 1000.,
            footprint as f64 / 1048576.
        );
        cpu = now;
    }
}
