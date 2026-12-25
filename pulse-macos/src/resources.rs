use super::*;
use std::{
    collections::HashMap,
    io::Read,
    os::fd::AsRawFd,
    process::{Command, Stdio},
    time::Duration,
};

unsafe extern "C" {
    fn pulse_usage(pid: i32, base: *mut rusage_info_v0, extra: *mut u64) -> i32;
    fn pulse_disk(values: *mut u64) -> i32;
    fn pulse_network(values: *mut u64) -> i32;
    fn pulse_battery(values: *mut i32) -> i32;
}

pub(super) fn usage(pid: i32) -> Field<(rusage_info_v0, Resources)> {
    let mut base = unsafe { zeroed() };
    let mut extra = [0; 3];
    let level = unsafe { pulse_usage(pid, &mut base, extra.as_mut_ptr()) };
    if level < 0 {
        return Err(error());
    }
    let mut resources = Resources {
        wakeups: Ok(base.ri_pkg_idle_wkups),
        ..Resources::default()
    };
    if level >= 2 {
        resources.disk = Traffic::sample([extra[0], extra[1]], 0);
    }
    if level >= 6 {
        resources.energy_nj = Ok(extra[2]);
    }
    Ok((base, resources))
}

pub(super) fn system() -> SystemResources {
    let traffic = |read: unsafe extern "C" fn(*mut u64) -> i32| {
        let mut v = [0; 3];
        if unsafe { read(v.as_mut_ptr()) } > 0 {
            Traffic::sample([v[0], v[1]], v[2])
        } else {
            Traffic::missing(Missing::Unsupported)
        }
    };
    let mut p = [0; 3];
    let battery = (unsafe { pulse_battery(p.as_mut_ptr()) } != 0).then_some(Battery {
        percent: p[0],
        ac: p[1] != 0,
        charging: p[2] != 0,
    });
    SystemResources {
        disk: traffic(pulse_disk),
        network: traffic(pulse_network),
        battery,
    }
}

// Read only the numeric process summary. The network page is opt-in; no
// reverse DNS, addresses, packet contents, files, shell or privileged helper.
pub(super) fn nettop() -> Field<Vec<u8>> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.try_lock().map_err(|_| Missing::Stale)?;
    bounded_output(
        "/usr/bin/nettop",
        &["-P", "-n", "-x", "-L", "1", "-J", "bytes_in,bytes_out"],
    )
}

pub(super) fn bounded_output(program: &str, args: &[&str]) -> Field<Vec<u8>> {
    output_until(
        program,
        args,
        Instant::now() + Duration::from_millis(300),
        &|| true,
    )
}

pub(super) fn output_until(
    program: &str,
    args: &[&str],
    deadline: Instant,
    active: &dyn Fn() -> bool,
) -> Field<Vec<u8>> {
    if !active() || Instant::now() >= deadline {
        return Err(Missing::Stale);
    }
    let mut child = Command::new(program)
        .args(args)
        // The bundle's allocation policy is for Pulse, not system tools.
        .env_remove("MallocSpaceEfficient")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| Missing::Unsupported)?;
    let result = (|| {
        let mut pipe = child.stdout.take().ok_or(Missing::Failed)?;
        if unsafe { fcntl(pipe.as_raw_fd(), F_SETFL, O_NONBLOCK) } < 0 {
            return Err(error());
        }
        let mut data = Vec::new();
        let mut buf = [0; 8192];
        while active() && Instant::now() < deadline {
            match pipe.read(&mut buf) {
                Ok(0)
                    if child
                        .try_wait()
                        .map_err(|_| Missing::Failed)?
                        .is_some_and(|s| s.success()) =>
                {
                    return Ok(data);
                }
                Ok(0) => {}
                Ok(n) => {
                    if data.len() + n > 1024 * 1024 {
                        return Err(Missing::Failed);
                    }
                    data.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(Missing::Failed),
            }
            if let Some(status) = child.try_wait().map_err(|_| Missing::Failed)? {
                if !status.success() {
                    return Err(Missing::Denied);
                }
                continue;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(Missing::Stale)
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}

pub(super) fn parse(data: &[u8]) -> Field<HashMap<i32, Field<[u64; 2]>>> {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    if lines.next().map(|v| v.trim_end_matches(',')) != Some(",bytes_in,bytes_out") {
        return Err(Missing::Unsupported);
    }
    let mut out = HashMap::new();
    for line in lines {
        let mut parts = line.trim_end_matches(',').rsplitn(3, ',');
        let Some(sent) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(received) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(pid) = parts
            .next()
            .and_then(|s| s.rsplit_once('.'))
            .and_then(|(_, p)| p.parse().ok())
        else {
            continue;
        };
        out.entry(pid)
            .and_modify(|v| *v = Err(Missing::Changed))
            .or_insert(Ok([received, sent]));
    }
    Ok(out)
}
pub(super) fn network_rows(rows: &mut [Process]) {
    let counts = nettop().and_then(|data| parse(&data));
    for p in rows {
        let value = counts.as_ref().map_err(|e| *e).and_then(|map| {
            let value = (*map.get(&p.key.pid).ok_or(Missing::Unsupported)?)?;
            check(p.key)?;
            Ok(value)
        });
        p.resources.network = match value {
            Ok(v) => Traffic::sample(v, 0),
            Err(e) => Traffic::missing(e),
        };
    }
}

#[test]
fn system_tools_do_not_inherit_pulse_allocator_policy() {
    let output = bounded_output(
        "/bin/sh",
        &["-c", r#"printf '%s' "${MallocSpaceEfficient-unset}""#],
    )
    .unwrap();
    assert_eq!(output, b"unset");
}

#[test]
fn process_summary_ignores_invalid_and_ambiguous_rows() {
    let table=parse(b",bytes_in,bytes_out,\napp.helper.18,123,4,\ntest,cli.22,7,9,\nfoo.9,0,0,\nbar.9,1,1,\ns.3,xx,0,\n").unwrap();
    assert_eq!(table[&18], Ok([123, 4]));
    assert_eq!(table[&22], Ok([7, 9]));
    assert_eq!(table[&9], Err(Missing::Changed));
    assert!(!table.contains_key(&3));
    assert!(parse(b",bytes_out,bytes_in,\n").is_err());
}
