// Pulse modification to cpui-render 0.5.0.
use std::time::{Duration, Instant};

// Avoid arming retries for ordinary ~60 Hz drags, even with timing jitter.
const BURST: Duration = Duration::from_millis(11);
const INTERVAL: Duration = Duration::from_millis(16);

/// Per window. Only the first paint at a new pixel size needs pacing.
#[derive(Default)]
pub(super) struct ResizeGate {
    pending: bool,
    last_change: Option<Instant>,
    last_paint: Option<Instant>,
    burst: bool,
}

impl ResizeGate {
    pub(super) fn changed(&mut self, now: Instant) {
        self.burst = self
            .last_change
            .replace(now)
            .is_some_and(|at| now.duration_since(at) < BURST);
        self.pending = true;
    }

    // Don't read the clock on normal, fixed-size frames.
    pub(super) fn defer(&self, now: impl FnOnce() -> Instant) -> bool {
        self.pending
            && self.burst
            && self
                .last_paint
                .is_some_and(|at| now().duration_since(at) < INTERVAL)
    }

    /// A failed acquire must not consume the pending resize or move its deadline.
    pub(super) fn painting(&mut self, now: impl FnOnce() -> Instant) {
        if self.pending {
            self.pending = false;
            self.last_paint = Some(now());
        }
    }
}
