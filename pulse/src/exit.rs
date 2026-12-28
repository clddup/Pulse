use super::*;
use pulse_core::confirmation::{Outcome, eligible};
use pulse_macos::exit::{Requests, recheck};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Exits {
    requests: Requests,
    pending: Option<(u64, ProcessKey, bool)>,
    follow_up: Option<(ProcessKey, Instant)>,
    message: Option<(String, Instant)>,
}

impl Exits {
    pub fn confirming(&self) -> bool {
        self.pending.is_some()
    }

    fn report(&mut self, key: ProcessKey, outcome: Outcome) {
        let label = match outcome {
            Outcome::Sent => "已发送退出请求",
            Outcome::Running => "仍在运行",
            Outcome::Exited | Outcome::Rejected(Missing::Gone) => "已退出",
            Outcome::Rejected(Missing::Denied) => "无权限或受保护",
            Outcome::Rejected(Missing::Unsupported) => "系统不支持安全退出",
            Outcome::Rejected(Missing::Stale) => "数据已过期，未执行",
            Outcome::Rejected(Missing::Changed) => "目标已变化，未执行",
            Outcome::Rejected(_) => "无法完成退出请求",
            Outcome::Cancelled => "已取消",
        };
        self.message = Some((
            format!("PID {} · {label}", key.pid),
            Instant::now() + Duration::from_secs(5),
        ));
    }

    pub fn status(&mut self, ui: &mut Ui) -> Option<&str> {
        let now = Instant::now();
        if let Some((key, due)) = self.follow_up {
            if due <= now {
                self.follow_up = None;
                self.report(key, recheck(key));
            } else {
                ui.request_repaint_after(due - now);
            }
        }
        if self
            .message
            .as_ref()
            .is_some_and(|(_, until)| *until <= now)
        {
            self.message = None;
        }
        let (text, until) = self.message.as_ref()?;
        ui.request_repaint_after(*until - now);
        Some(text)
    }
}

impl Pulse {
    fn live_target(&self, key: ProcessKey) -> bool {
        !self.paused
            && !self.idle
            && self.error.is_none()
            && self.monitor.is_some()
            && self.snapshot.as_ref().is_some_and(|s| {
                s.end.elapsed() < 2 * self.period()
                    && s.get(key).is_some_and(|p| eligible(p, self.uid).is_ok())
            })
            && match &self.connections {
                Some(panel) => panel.live_owner(key, 2 * self.period()),
                None => self.apps.visible(&self.view).contains(&key),
            }
    }

    pub(super) fn can_stop(&self, key: ProcessKey) -> bool {
        self.native.is_some()
            && !self.exits.confirming()
            && self.exits.follow_up.is_none()
            && self.live_target(key)
    }

    pub(super) fn ask_exit(&mut self, key: ProcessKey, detail: bool) {
        if !self.can_stop(key) {
            return;
        }
        let Some(p) = self.snapshot.as_ref().and_then(|s| s.get(key)) else {
            return;
        };
        let id = match self.exits.requests.prepare(p) {
            Ok(id) => id,
            Err(e) => {
                self.exits.report(key, Outcome::Rejected(e));
                return;
            }
        };
        let name = cell(p, Column::Name, &self.users).replace(char::is_control, " ");
        let started = cell(p, Column::Start, &self.users);
        if self
            .native
            .as_ref()
            .is_some_and(|bar| bar.exit_sheet(id, &name, key.pid, &started, detail))
        {
            self.exits.pending = Some((id, key, detail));
        } else {
            self.exits.requests.cancel();
            self.exits.report(key, Outcome::Rejected(Missing::Failed));
        }
    }

    pub(super) fn decide_exit(&mut self, id: u64, confirmed: bool) {
        let Some((pending, key, detail)) = self.exits.pending else {
            return;
        };
        if id != pending {
            return;
        }
        self.exits.pending = None;
        let target = if detail {
            self.details.as_ref().and_then(detail::Details::key)
        } else {
            self.active_key()
        };
        let outcome = if !confirmed {
            self.exits.requests.cancel();
            Outcome::Cancelled
        } else if !self.live_target(key) || target != Some(key) {
            self.exits.requests.cancel();
            match recheck(key) {
                Outcome::Running if target != Some(key) => Outcome::Rejected(Missing::Changed),
                Outcome::Running => Outcome::Rejected(Missing::Stale),
                other => other,
            }
        } else {
            self.exits.requests.confirm(id, true)
        };
        if outcome == Outcome::Sent {
            self.exits.follow_up = Some((key, Instant::now() + Duration::from_secs(2)));
        }
        self.exits.report(key, outcome);
    }
}
