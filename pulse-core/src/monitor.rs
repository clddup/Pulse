use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub const BACKGROUND_SECONDS: [u64; 6] = [1, 2, 5, 10, 15, 30];
const WARMUP: Duration = Duration::from_millis(250);
pub const TREND_CAPACITY: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    System,
    Resident,
    Reopen,
}

struct Plan {
    epoch: u64,
    period: Option<Duration>,
    mode: Mode,
    seed: Option<Arc<Snapshot>>,
    seed_period: Duration,
}
enum Command {
    Configure(Plan),
    Retime(Duration),
}
impl Plan {
    fn retime(&mut self, period: Duration, last: Option<&Snapshot>, deadline: &mut Instant) {
        let Some(old) = self.period else { return };
        if matches!(self.mode, Mode::System | Mode::Resident) {
            return;
        }
        self.period = Some(period);
        // Keep the special first-read deadline when reopening a window.
        if self.mode == Mode::Normal {
            self.seed_period = self.seed_period.max(old);
            // An overdue faster rate starts now, not with catch-up reads.
            let now = Instant::now();
            *deadline = last.map_or(now, |s| now.max(s.begin + period));
        }
    }
}

/// A menu tracking loop can delay the UI for several samples. Keep just
/// their aggregate readings, never a backlog of process tables.
pub struct TrendSample {
    pub generation: u64,
    pub begin: Instant,
    pub wall: SystemTime,
    pub period: Duration,
    pub baseline_period: Duration,
    pub cpu: Field<Load>,
    pub used: Field<u64>,
    pub total: Field<u64>,
    pub disk: [Field<f64>; 2],
    pub network: [Field<f64>; 2],
    pub power_mw: Option<f64>,
}
impl TrendSample {
    pub fn new(s: &Snapshot, period: Duration, baseline_period: Duration) -> Self {
        Self {
            generation: s.generation,
            begin: s.begin,
            wall: s.wall,
            period,
            baseline_period,
            cpu: s.cpu,
            used: s.pages.and_then(Pages::used),
            total: s.total,
            disk: s.resources.disk.rate,
            network: s.resources.network.rate,
            power_mw: s
                .rows
                .iter()
                .filter_map(|p| p.resources.power_mw.ok())
                .reduce(|a, b| a + b),
        }
    }
}
pub struct Update {
    pub epoch: u64,
    pub generation: u64,
    pub data: Field<Arc<Snapshot>>,
    pub trends: VecDeque<TrendSample>,
}
type Slot = Arc<Mutex<Option<Update>>>;
impl Update {
    // Coalesce notifications and process tables, not measured chart points.
    fn publish(mut self, slot: &Slot, trend: Option<TrendSample>) -> bool {
        let mut pending = slot.lock().unwrap();
        let mut old = pending.take();
        let notify = old.as_ref().is_none_or(|u| u.epoch != self.epoch);
        if let Some(prior) = &mut old
            && prior.epoch == self.epoch
        {
            self.trends = std::mem::take(&mut prior.trends);
        }
        if let Some(point) = trend {
            if self.trends.len() == TREND_CAPACITY {
                self.trends.pop_front();
            }
            self.trends.push_back(point);
        }
        *pending = Some(self);
        drop(pending);
        notify
    }
}
pub struct Monitor {
    tx: mpsc::Sender<Command>,
    latest: Slot,
    epoch: u64,
}
impl Monitor {
    pub fn start<S: Source>(
        make_source: impl FnOnce() -> S + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Command>();
        let latest = Slot::default();
        let slot = latest.clone();
        thread::spawn(move || {
            let mut source = make_source();
            let mut generation = 0;
            let mut previous: Option<Arc<Snapshot>> = None;
            let mut deadline = Instant::now();
            let mut plan = Plan {
                epoch: 0,
                period: None,
                mode: Mode::Normal,
                seed: None,
                seed_period: Duration::ZERO,
            };
            loop {
                let msg = match plan.period {
                    None => rx.recv().ok(),
                    Some(_) => {
                        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                            Ok(next) => Some(next),
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                        }
                    }
                };
                if let Some(command) = msg {
                    // Apply in order: a rate change cannot supersede a pending
                    // pause, restart or window handoff.
                    match command {
                        Command::Retime(period) => {
                            plan.retime(period, previous.as_deref(), &mut deadline);
                            continue;
                        }
                        Command::Configure(next) => plan = next,
                    }
                    // Only an explicit window handoff carries counters across
                    // epochs. Never seed from an in-flight or paused sample.
                    previous = plan.seed.take();
                    deadline = Instant::now();
                    if let Some(last) = &previous {
                        let delay = if matches!(plan.mode, Mode::System | Mode::Resident) {
                            plan.period.unwrap_or_default()
                        } else {
                            Duration::from_millis(100)
                        };
                        deadline = deadline.max(last.begin + delay);
                    }
                    continue;
                }
                let Some(period) = plan.period else { break };
                generation += 1;
                let begin = Instant::now();
                let wall = SystemTime::now();
                let raw = if plan.mode == Mode::System {
                    source.read_system()
                } else {
                    source.read(generation)
                };
                let reopening = plan.mode == Mode::Reopen;
                // Only the first delta may span the previous, slower cadence.
                let baseline_period = period.max(std::mem::take(&mut plan.seed_period));
                let data = Snapshot::derive(
                    generation,
                    begin,
                    wall,
                    raw,
                    previous.as_deref(),
                    baseline_period,
                )
                .map(Arc::new);
                previous = data.as_ref().ok().cloned();
                let trend = previous
                    .as_deref()
                    .map(|s| TrendSample::new(s, period, baseline_period));
                let update = Update {
                    epoch: plan.epoch,
                    generation,
                    data,
                    trends: VecDeque::new(),
                };
                if update.publish(&slot, trend) {
                    wake()
                }
                if reopening {
                    // Process counters start only when the window is requested.
                    // Take one short second sample rather than waiting up to 5 s.
                    plan.mode = Mode::Normal;
                    deadline += period.min(WARMUP);
                } else {
                    deadline += period;
                }
                if deadline <= Instant::now() {
                    deadline = Instant::now() + period
                }
            }
        });
        Self {
            tx,
            latest,
            epoch: 0,
        }
    }
    pub fn set(&mut self, period: Option<Duration>) {
        self.configure(Mode::Normal, period, None);
    }
    /// Change only the foreground deadline. No epoch change or counter reset.
    pub fn retime(&self, period: Duration) {
        if !period.is_zero() {
            let _ = self.tx.send(Command::Retime(period));
        }
    }
    pub fn background(&mut self, period: Duration, seed: Option<(&Snapshot, Duration)>) {
        self.configure(Mode::System, Some(period), system_seed(seed));
    }
    pub fn reopen(&mut self, period: Duration, seed: Option<(&Snapshot, Duration)>) {
        self.configure(Mode::Reopen, Some(period), system_seed(seed));
    }
    /// Only for opt-in background process sampling. Keep the same process
    /// baselines across the handoff, but never retain queued snapshots.
    pub fn resident(
        &mut self,
        period: Duration,
        seed: Option<(Arc<Snapshot>, Duration)>,
        reopening: bool,
    ) {
        self.configure(
            if reopening {
                Mode::Reopen
            } else {
                Mode::Resident
            },
            Some(period),
            seed,
        );
    }
    fn configure(
        &mut self,
        mode: Mode,
        period: Option<Duration>,
        seed: Option<(Arc<Snapshot>, Duration)>,
    ) {
        self.epoch += 1;
        let _ = self.tx.send(Command::Configure(Plan {
            epoch: self.epoch,
            period: period.filter(|d| !d.is_zero()),
            mode,
            seed_period: seed.as_ref().map_or(Duration::ZERO, |(_, period)| *period),
            seed: seed.map(|(s, _)| s),
        }));
    }
    pub fn take(&self) -> Option<Update> {
        self.latest
            .lock()
            .unwrap()
            .take()
            .filter(|u| u.epoch == self.epoch)
    }
}

fn system_seed(seed: Option<(&Snapshot, Duration)>) -> Option<(Arc<Snapshot>, Duration)> {
    seed.map(|(s, p)| (Arc::new(s.system_only()), p))
}
