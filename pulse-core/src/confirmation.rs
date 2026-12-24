//! Single-use confirmation contract.
//! Backends must operate on their retained instance, never just a rechecked PID.
use crate::{Field, Missing, Process, ProcessKey, Start};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Cancelled,
    Sent,
    Running,
    Exited,
    Rejected(Missing),
}

pub trait BoundTarget {
    fn inspect(&self) -> Field<Process>;
    fn protected(&self) -> bool;
    fn request(&mut self) -> Field<()>;
}

#[derive(Default)]
pub struct Confirmation {
    serial: u64,
    pending: Option<(u64, Process)>,
}

pub fn eligible(p: &Process, uid: u32) -> Field<()> {
    if uid == 0
        || p.key.pid <= 1
        || p.key.pid as u32 == std::process::id()
        || p.uid != Ok(uid)
        || !matches!(p.key.start,Start::Mach(v) if v>0)
        || p.started.is_err()
        || p.name.as_ref().ok().is_none_or(|n| {
            n.is_empty()
                || matches!(
                    n.as_str(),
                    "launchd"
                        | "loginwindow"
                        | "WindowServer"
                        | "Finder"
                        | "Dock"
                        | "SystemUIServer"
                        | "ControlCenter"
                        | "kernel_task"
                        | "WindowManager"
                )
        })
    {
        Err(Missing::Denied)
    } else {
        Ok(())
    }
}
impl Confirmation {
    pub fn prepare(&mut self, process: &Process, uid: u32) -> Field<u64> {
        self.pending = None;
        eligible(process, uid)?;
        self.serial = self.serial.checked_add(1).ok_or(Missing::Failed)?;
        self.pending = Some((self.serial, process.clone()));
        Ok(self.serial)
    }
    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn confirm(
        &mut self,
        id: u64,
        uid: u32,
        live: bool,
        target: &mut impl BoundTarget,
    ) -> Outcome {
        if !self.pending.as_ref().is_some_and(|(n, _)| *n == id) {
            return Outcome::Cancelled;
        }
        let (_, p) = self.pending.take().unwrap();
        if !live {
            return Outcome::Rejected(Missing::Stale);
        }
        let result = target.inspect().and_then(|current| {
            if current.key != p.key || current.name != p.name || current.started != p.started {
                return Err(Missing::Changed);
            }
            eligible(&current, uid)?;
            if target.protected() {
                return Err(Missing::Denied);
            }
            target.request()
        });
        match result {
            Ok(()) => Outcome::Sent,
            Err(Missing::Gone) => Outcome::Exited,
            Err(e) => Outcome::Rejected(e),
        }
    }
    pub fn recheck(key: ProcessKey, target: &impl BoundTarget) -> Outcome {
        match target.inspect() {
            Ok(p) if p.key == key => Outcome::Running,
            Ok(_) => Outcome::Rejected(Missing::Changed),
            Err(Missing::Gone) => Outcome::Exited,
            Err(e) => Outcome::Rejected(e),
        }
    }
}
