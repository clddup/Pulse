//! On-demand only. Hold an OS-issued instance token across confirmation,
//! never a task port, and never fall back to PID-only signals.
use super::{Mac, bsd, check, my_uid, path};
use pulse_core::{confirmation::*, *};

#[repr(C)]
struct Token([u32; 8]);
unsafe extern "C" {
    fn pulse_exit_capture(pid: i32, out: *mut Token) -> i32;
    fn pulse_exit_request(pid: i32, expected: *const Token) -> i32;
}

fn result(err: i32) -> Field<()> {
    match err {
        0 => Ok(()),
        libc::ESRCH => Err(Missing::Gone),
        libc::ESTALE => Err(Missing::Changed),
        libc::EPERM | libc::EACCES => Err(Missing::Denied),
        libc::ENOTSUP | libc::ENOSYS => Err(Missing::Unsupported),
        _ => Err(Missing::Failed),
    }
}

fn allowed(key: ProcessKey) -> Field<()> {
    check(key)?;
    let meta = bsd(key.pid)?;
    let uid = my_uid();
    if meta.pbi_status == libc::SZOMB {
        return Err(Missing::Gone);
    }
    if meta.pbi_pid != key.pid as u32 || meta.pbi_flags & 1 != 0 // PROC_FLAG_SYSTEM
        || [meta.pbi_uid, meta.pbi_ruid, meta.pbi_svuid] != [uid; 3]
    {
        return Err(Missing::Denied);
    }
    let exe = path(key)?;
    if !exe.starts_with('/')
        || [
            "/System/Library/",
            "/usr/libexec/",
            "/usr/sbin/",
            "/sbin/",
            "/Library/Apple/",
            "/Library/PrivilegedHelperTools/",
        ]
        .iter()
        .any(|dir| exe.starts_with(dir))
    {
        return Err(Missing::Denied);
    }
    Ok(())
}

struct Target {
    key: ProcessKey,
    token: Token,
}
impl BoundTarget for Target {
    fn inspect(&self) -> Field<Process> {
        check(self.key)?;
        let row = Mac::default().row(self.key.pid, 0);
        check(self.key)?;
        Ok(row)
    }
    fn protected(&self) -> bool {
        allowed(self.key).is_err()
    }
    fn request(&mut self) -> Field<()> {
        // The bridge verifies the saved token a final time before delivery.
        result(unsafe { pulse_exit_request(self.key.pid, &self.token) })
    }
}

#[derive(Default)]
pub struct Requests {
    gate: Confirmation,
    pending: Option<(u64, Target)>,
}
impl Requests {
    pub fn prepare(&mut self, p: &Process) -> Field<u64> {
        self.cancel();
        let id = self.gate.prepare(p, my_uid())?;
        allowed(p.key)?;
        let mut token = Token([0; 8]);
        let captured = unsafe { pulse_exit_capture(p.key.pid, &mut token) };
        check(p.key)?;
        result(captured)?;
        self.pending = Some((id, Target { key: p.key, token }));
        Ok(id)
    }
    pub fn cancel(&mut self) {
        self.pending = None;
        self.gate.cancel();
    }
    pub fn confirm(&mut self, id: u64, live: bool) -> Outcome {
        if self.pending.as_ref().map(|p| p.0) != Some(id) {
            return Outcome::Cancelled;
        }
        let (_, mut target) = self.pending.take().unwrap();
        self.gate.confirm(id, my_uid(), live, &mut target)
    }
}

pub fn recheck(key: ProcessKey) -> Outcome {
    match check(key).and_then(|_| bsd(key.pid)) {
        Ok(meta) if meta.pbi_status == libc::SZOMB => Outcome::Exited,
        Ok(_) => match check(key) {
            Ok(()) => Outcome::Running,
            Err(Missing::Gone) => Outcome::Exited,
            Err(e) => Outcome::Rejected(e),
        },
        Err(Missing::Gone) => Outcome::Exited,
        Err(e) => Outcome::Rejected(e),
    }
}
