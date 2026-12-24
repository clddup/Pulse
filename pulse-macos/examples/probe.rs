use pulse_core::*;
use std::time::*;
fn main() {
    let mut args = std::env::args().skip(1);
    let pid = args
        .next()
        .map(|p| p.parse().unwrap())
        .unwrap_or(std::process::id() as i32);
    let count = args.next().map(|s| s.parse().unwrap()).unwrap_or(3);
    let period = Duration::from_secs(args.next().map(|s| s.parse().unwrap()).unwrap_or(1));
    let mut mac = pulse_macos::Mac::default();
    let mut prev = None;
    for generation in 1..=count {
        let begin = Instant::now();
        let wall = SystemTime::now();
        let raw = mac.read(generation);
        let s = Snapshot::derive(generation, begin, wall, raw, prev.as_ref(), period)
            .expect("enumeration");
        println!(
            "#{generation} {:?} {:?} complete={}/{} load={:?} pages={:?} total={:?} swap={:?}",
            wall,
            s.end - begin,
            s.rows.len() - s.partial,
            s.rows.len(),
            s.cpu,
            s.pages,
            s.total,
            s.swap
        );
        if let Some(p) = s.rows.iter().find(|p| p.key.pid == pid) {
            println!(
                "pid={pid} start={:?} ns={:?} cpu={:?} footprint={:?} rss={:?} threads={:?} path_access={:?}",
                p.key.start,
                p.cpu_ns,
                p.cpu,
                p.memory,
                p.rss,
                p.threads,
                pulse_macos::path(p.key).map(|_| ())
            );
        } else {
            println!("pid={pid} absent")
        }
        prev = Some(s);
        if generation < count {
            std::thread::sleep(period.saturating_sub(begin.elapsed()))
        }
    }
}
