use pulse_core::confirmation::*;
use pulse_core::*;
use pulse_macos::*;
use std::process::{Command, Stdio};

#[test]
fn background_samples_are_system_only() {
    let mut source = Mac::default();
    for _ in 1..=2 {
        let raw = source.read_system();
        assert!(raw.rows.unwrap().is_empty());
        assert!(!raw.ticks.unwrap().is_empty());
        assert!(raw.total.unwrap() > 0);
    }
}

struct Pipe(std::process::Child);

#[test]
#[ignore = "requires local task-name access; only signals a test-owned cat"]
fn exit_only_confirmed_child() {
    use std::{
        os::unix::process::ExitStatusExt,
        time::{Duration, Instant},
    };
    let spawn = || {
        Pipe(
            Command::new("/bin/cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let mut a = spawn();
    let mut b = spawn();
    let p = a.inspect().unwrap();
    assert_eq!(b.inspect().unwrap().name, p.name);
    let mut requests = exit::Requests::default();
    let id = requests.prepare(&p).unwrap();
    requests.cancel();
    assert_eq!(requests.confirm(id, true), Outcome::Cancelled);
    let id = requests.prepare(&p).unwrap();
    assert_eq!(
        requests.confirm(id, false),
        Outcome::Rejected(Missing::Stale)
    );
    assert!(a.0.try_wait().unwrap().is_none());
    let mut changed = p.clone();
    changed.key.start = Start::Mach(1);
    assert_eq!(requests.prepare(&changed), Err(Missing::Changed));
    let id = requests.prepare(&p).unwrap();
    assert_eq!(requests.confirm(id - 1, true), Outcome::Cancelled);
    assert_eq!(requests.confirm(id, true), Outcome::Sent);
    assert_eq!(requests.confirm(id, true), Outcome::Cancelled);
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(status) = a.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    assert_eq!(exit::recheck(p.key), Outcome::Exited);
    assert!(b.0.try_wait().unwrap().is_none());
    let id = requests.prepare(&b.inspect().unwrap()).unwrap();
    drop(b.0.stdin.take());
    b.0.wait().unwrap();
    assert_eq!(requests.confirm(id, true), Outcome::Exited);
}

#[test]
#[ignore = "requires local task-name access; only signals a test-owned shell"]
fn exit_request_does_not_escalate() {
    use std::io::Read;
    let mut child = Pipe(
        Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; printf ready; read line; exit 0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut ready = [0; 5];
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    assert_eq!(&ready, b"ready");
    let p = child.inspect().unwrap();
    let mut requests = exit::Requests::default();
    let id = requests.prepare(&p).unwrap();
    assert_eq!(requests.confirm(id, true), Outcome::Sent);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(exit::recheck(p.key), Outcome::Running);
    drop(child.0.stdin.take());
    assert!(child.0.wait().unwrap().success());
}

#[test]
fn inspect_own_child_arguments_not_environment() {
    inspect_arguments("with space");
}

#[test]
fn inspect_large_arguments_without_truncating_the_last_one() {
    inspect_arguments(&"x".repeat(48 * 1024));
}

fn inspect_arguments(argument: &str) {
    use std::io::Read;
    let args = [
        "-c",
        "printf ready; read line",
        "pulse-test",
        argument,
        "",
        "it's",
        "中文",
        "--port=1234",
    ];
    let mut child = Command::new("/bin/sh")
        .args(args)
        .env_clear()
        .env("PULSE_ONLY_ENV", "not-an-argument")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for exec and shell initialization, not just PID allocation.
    let mut ready = [0; 5];
    child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
    assert_eq!(&ready, b"ready");
    let key = Mac::default()
        .read(1)
        .rows
        .unwrap()
        .into_iter()
        .find(|p| p.key.pid == child.id() as i32)
        .unwrap()
        .key;
    let result = arguments(key);
    drop(child.stdin.take());
    child.wait().unwrap();
    let argv = result.unwrap();
    assert_eq!(argv[0], b"/bin/sh");
    assert_eq!(argv[1..], args.map(str::as_bytes));
    assert!(arguments(key).is_err());
}
impl BoundTarget for Pipe {
    fn inspect(&self) -> Field<Process> {
        Mac::default()
            .read(1)
            .rows?
            .into_iter()
            .find(|p| p.key.pid as u32 == self.0.id())
            .ok_or(Missing::Gone)
    }
    fn protected(&self) -> bool {
        false
    }
    fn request(&mut self) -> Field<()> {
        // An EOF to this child's private pipe cannot target another PID.
        drop(self.0.stdin.take().ok_or(Missing::Gone)?);
        Ok(())
    }
}

#[test]
fn same_name_distinct_identity_and_exit() {
    let child = || {
        Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut a = Pipe(child());
    let mut b = child();
    let mut mac = Mac::default();
    let snapshot = Snapshot::derive(
        1,
        std::time::Instant::now(),
        std::time::SystemTime::now(),
        mac.read(1),
        None,
        std::time::Duration::from_secs(1),
    )
    .unwrap();
    let rows = &snapshot.rows;
    let find = |pid: u32| rows.iter().find(|p| p.key.pid == pid as i32).unwrap();
    let (one, two) = (find(a.0.id()), find(b.id()));
    let parent = find(std::process::id());
    let mut view = View::default();
    view.set_tree(true);
    for target in [one, two] {
        assert_eq!(snapshot.parent(target).unwrap().key, parent.key);
        view.refresh(
            &snapshot,
            &target.key.pid.to_string(),
            None,
            Column::Pid,
            false,
        );
        assert_eq!(view.first_match, Some(target.key));
        let i = view.keys.iter().position(|key| *key == target.key).unwrap();
        assert_eq!(view.keys[i - 1], parent.key);
        assert_eq!(
            view.tree_row(i).unwrap().depth,
            view.tree_row(i - 1).unwrap().depth + 1
        );
    }
    assert_eq!(one.uid, Ok(my_uid()));
    assert!(one.key.reliable() && two.key.reliable());
    assert_ne!(one.key, two.key);
    assert!(path(one.key).unwrap().ends_with("/cat"));
    assert_eq!(
        path(ProcessKey {
            start: Start::Mach(1),
            ..one.key
        }),
        Err(Missing::Changed)
    );
    assert_eq!(a.inspect().unwrap().key, one.key);
    let mut gate = Confirmation::default();
    let id = gate.prepare(one, my_uid()).unwrap();
    gate.cancel();
    assert_eq!(gate.confirm(id, my_uid(), true, &mut a), Outcome::Cancelled);
    assert!(a.0.try_wait().unwrap().is_none());
    let id = gate.prepare(one, my_uid()).unwrap();
    assert_eq!(gate.confirm(id, my_uid(), true, &mut a), Outcome::Sent);
    a.0.wait().unwrap();
    assert_eq!(Confirmation::recheck(one.key, &a), Outcome::Exited);
    let after = mac.read(2).rows.unwrap();
    assert!(!after.iter().any(|p| p.key == one.key));
    assert!(after.iter().any(|p| p.key == two.key));
    assert!(b.try_wait().unwrap().is_none());
    drop(b.stdin.take());
    b.wait().unwrap();
}

#[test]
fn cpu_time_is_nanoseconds() {
    use std::time::*;
    fn cpu_ns() -> u64 {
        let mut r: libc::rusage = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) }, 0);
        [r.ru_utime, r.ru_stime]
            .into_iter()
            .map(|t| t.tv_sec as u64 * 1_000_000_000 + t.tv_usec as u64 * 1000)
            .sum()
    }
    let mut mac = Mac::default();
    let mut read = |n| {
        mac.read(n)
            .rows
            .unwrap()
            .into_iter()
            .find(|p| p.key.pid as u32 == std::process::id())
            .unwrap()
            .cpu_ns
            .unwrap()
    };
    let start = read(1);
    let before = cpu_ns();
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(400) {
        std::hint::spin_loop();
    }
    let expected = cpu_ns() - before;
    let actual = read(2) - start;
    println!("getrusage={expected} ns, converted Mach={actual} ns");
    // Bracketing full process enumerations adds work; catch tick/unit errors, not sampling noise.
    assert!(actual.abs_diff(expected) < 100_000_000);
}
