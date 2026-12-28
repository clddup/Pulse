//! Presentation only. Filtering and process actions still use numeric UIDs.
use cpui::Waker;
use pulse_core::Snapshot;
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const MAX_USERS: usize = 256;
type Names = HashMap<u32, Option<String>>;

#[derive(Default)]
pub struct Users {
    names: Names,
    generation: Option<u64>,
    refreshed: Option<Instant>,
    pending: Option<Receiver<(bool, Names)>>,
}

impl Users {
    pub fn name(&self, uid: u32) -> Option<&str> {
        self.names.get(&uid)?.as_deref()
    }

    pub fn refresh(&mut self, s: &Snapshot, wake: Waker) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((true, names)) => self.names = names,
                Ok((false, names)) => self.names.extend(names),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.pending = None;
        }
        if self.generation == Some(s.generation) {
            return;
        }
        self.generation = Some(s.generation);
        // Keep the previous labels visible during a periodic refresh.
        let renew = self
            .refreshed
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(300));
        let room = if renew {
            MAX_USERS
        } else {
            MAX_USERS - self.names.len()
        };
        let mut missing = HashSet::new();
        for uid in s.rows.iter().filter_map(|p| p.uid.ok()) {
            if missing.len() >= room {
                break;
            }
            if renew || !self.names.contains_key(&uid) {
                missing.insert(uid);
            }
        }
        if missing.is_empty() {
            return;
        }
        // One short-lived worker per batch, no idle thread or per-process I/O.
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("pulse-users".into())
            .spawn(move || {
                let names = missing
                    .into_iter()
                    .map(|uid| (uid, pulse_macos::user_name(uid)))
                    .collect();
                if tx.send((renew, names)).is_ok() {
                    wake.wake();
                }
            })
            .is_ok()
        {
            if renew {
                self.refreshed = Some(Instant::now());
            }
            self.pending = Some(rx);
        }
    }

    #[cfg(any(test, feature = "lifecycle-test"))]
    pub fn sample() -> Self {
        Self {
            names: HashMap::from([
                (501, Some("demo".into())),
                (0, Some("root".into())),
                (pulse_core::NOBODY_UID, Some("nobody".into())),
                (278, Some("_accessoryupdater".into())),
            ]),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_account_is_inferred_from_uid_before_lookup() {
        let pending = Users::default();
        for uid in [0, 501, pulse_core::NOBODY_UID] {
            assert_eq!(pending.name(uid), None);
        }
    }

    #[test]
    fn resolves_one_batch_and_reuses_it_across_samples() {
        let mut app = crate::fixture::fixture();
        let s = std::sync::Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        for row in &mut s.rows {
            row.uid = Ok(0);
        }
        s.rows[1].uid = Ok(pulse_core::NOBODY_UID);
        let (tx, rx) = mpsc::channel();
        let wake = Waker::new(move || tx.send(()).unwrap());
        let mut users = Users::default();
        users.refresh(s, wake.clone());
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        users.refresh(s, wake.clone());
        assert_eq!(users.name(0), Some("root"));
        assert_eq!(users.name(pulse_core::NOBODY_UID), Some("nobody"));
        assert_eq!(users.names.len(), 2);
        s.generation += 1;
        users.refresh(s, wake);
        assert!(users.pending.is_none());
    }
}
