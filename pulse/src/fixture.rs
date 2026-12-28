use super::*;
use std::time::Instant;

#[cfg(feature = "lifecycle-test")]
pub(super) fn sample_icons() -> std::collections::HashMap<&'static str, cpui::Bitmap> {
    let side = pulse_macos::ICON_SIZE;
    [
        ("Finder", c"com.apple.finder"),
        ("Safari", c"com.apple.Safari"),
        ("Terminal", c"com.apple.Terminal"),
        ("Reminders", c"com.apple.reminders"),
        ("Spotlight", c"com.apple.Spotlight"),
        ("Xcode", c"com.apple.dt.Xcode"),
        ("Preview", c"com.apple.Preview"),
        ("Mail", c"com.apple.mail"),
        ("Dock", c"com.apple.dock"),
        ("Music", c"com.apple.Music"),
        ("Notes", c"com.apple.Notes"),
        ("Calendar", c"com.apple.iCal"),
        ("TextEdit", c"com.apple.TextEdit"),
        ("Simulator", c"com.apple.iphonesimulator"),
        ("ControlCenter", c"com.apple.controlcenter"),
        ("Photos", c"com.apple.Photos"),
        ("Messages", c"com.apple.MobileSMS"),
    ]
    .into_iter()
    .filter_map(|(name, bundle)| {
        let pixels = pulse_macos::installed_icon(bundle)?;
        Some((name, cpui::Bitmap::from_rgba(side, side, pixels)?))
    })
    .collect()
}

pub(super) fn fixture() -> Pulse {
    let mut app = Pulse {
        uid: 501,
        users: users::Users::sample(),
        details: Some(detail::Details::new(cpui::Waker::new(|| {}))),
        ..Pulse::default()
    };
    app.details.as_mut().unwrap().sample = true;
    app.icons.sample = Some(Default::default());
    let base = Instant::now() - Duration::from_secs(60);
    let start = SystemTime::now() - Duration::from_secs(60);
    let mut counts = [0u64; 5];
    for i in 1u64..=60 {
        let at = base + Duration::from_secs(i);
        for (j, n) in counts.iter_mut().enumerate() {
            let t = i + 13 * j as u64;
            let spike = 4u64.saturating_sub((t % 29).abs_diff(13));
            *n += (10 + (t * t * 11 + 7 * t) % 21 + 25 * spike)
                * [180_000, 52_000, 80_000, 12_000, 9_000_000][j];
        }
        let [read, write, down, up, energy] = counts;
        let rows = (0..1000)
            .map(|j| Process {
                resources: Resources {
                    disk: Traffic::sample(
                        [i * 3_000_000 / (j as u64 + 1), i * 950_000 / (j as u64 + 1)],
                        0,
                    ),
                    network: Traffic::sample(
                        [i * 800_000 / (j as u64 + 1), i * 280_000 / (j as u64 + 1)],
                        0,
                    ),
                    energy_nj: Ok(energy / (j as u64 + 1)),
                    wakeups: Ok(i * 30 / (j as u64 + 1)),
                    ..Resources::default()
                },
                key: ProcessKey {
                    session: 123,
                    pid: 3001 + j,
                    start: Start::Mach(j as u64 + 20),
                },
                name: Ok([
                    "node",
                    "node",
                    "WindowServer",
                    "Finder",
                    "Safari",
                    "Terminal",
                    "Reminders",
                    "Spotlight",
                    "Xcode",
                    "Preview",
                    "Mail",
                    "Dock",
                    "Music",
                    "Notes",
                    "Calendar",
                    "TextEdit",
                    "Simulator",
                    "ControlCenter",
                    "Photos",
                    "Messages",
                ][j as usize % 20]
                    .to_string()),
                at,
                uid: Ok(if j % 5 == 2 { 0 } else { 501 }),
                ppid: Ok(match j {
                    1 => 3001,
                    16 => 3009,
                    20 | 40 => 3006,
                    21 => 3021,
                    41 => 3041,
                    _ => 1,
                }),
                started: Ok(1798086000000000 + j as u64 * 1000),
                cpu_ns: Ok(i * 891_000_000 / (j as u64 + 1)),
                cpu: Err(Missing::Baseline),
                memory: Ok(684_345_678 / (j as u64 + 1)),
                rss: Ok(40000000),
                threads: Ok(23 + j as u32),
            })
            .collect();
        let raw = Raw {
            resources: SystemResources {
                disk: Traffic::sample([read, write], 1),
                network: Traffic::sample([down, up], 1),
                battery: Some(Battery {
                    percent: 86,
                    ac: true,
                    charging: true,
                }),
            },
            ticks: Ok(vec![[i as u32 * 25, 0, i as u32 * 12, i as u32 * 63]]),
            pages: Ok(Pages {
                internal: 310000 + i * 360 + if (20..45).contains(&i) { 32000 } else { 0 },
                purgeable: 3200,
                wired: 198000,
                compressed: 73000,
                size: 16384,
            }),
            total: Ok(16 << 30),
            swap: Ok(256 << 20),
            rows: Ok(rows),
        };
        let mut s = Snapshot::derive(
            i,
            at,
            start + Duration::from_secs(i),
            raw,
            app.snapshot.as_deref(),
            Duration::from_secs(1),
        )
        .unwrap();
        let burst = |peak: u64| (4.0 - i.abs_diff(peak) as f64).max(0.);
        let user = 9.
            + ((i * 7 + i * i * 11) % 19) as f64
            + 9. * burst(17)
            + 5. * burst(23)
            + 7. * burst(48);
        s.cpu = Ok(Load {
            user,
            system: 6.,
            idle: 94. - user,
        });
        app.history.push(&s, app.period());
        app.snapshot = Some(Arc::new(s));
    }
    app
}
