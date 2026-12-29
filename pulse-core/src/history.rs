//! Bounded aggregate samples and opt-in per-identity growth. No UI or wire types.
use super::*;
use std::collections::VecDeque;

pub const TREND_WINDOW: Duration = Duration::from_secs(60);
impl TrendSample {
    pub fn follows(&self, generation: u64, wall: SystemTime, period: Duration) -> bool {
        generation != 0
            && generation.checked_add(1) == Some(self.generation)
            && self
                .wall
                .duration_since(wall)
                .is_ok_and(|dt| dt <= self.baseline_period.max(period).mul_f32(1.6))
    }
}
#[derive(Default)]
pub struct Timeline(VecDeque<TrendSample>);
impl Timeline {
    pub fn push(&mut self, p: TrendSample) {
        if self.0.back().is_some_and(|v| v.generation == p.generation) {
            return;
        }
        if self.0.back().is_some_and(|v| v.wall > p.wall) {
            self.0.clear();
        }
        while self.0.len() >= TREND_CAPACITY
            || self.0.front().is_some_and(|v| {
                p.wall
                    .duration_since(v.wall)
                    .is_ok_and(|d| d > TREND_WINDOW)
            })
        {
            self.0.pop_front();
        }
        self.0.push_back(p);
    }
    pub fn recent(&self, s: &Snapshot, duration: Duration) -> Vec<TrendSample> {
        self.0
            .iter()
            .filter(|p| {
                p.begin <= s.begin && s.wall.duration_since(p.wall).is_ok_and(|dt| dt <= duration)
            })
            .copied()
            .collect()
    }
}

pub const GROWTH_SAMPLES: usize = 11;

#[derive(Default)]
pub struct Growth {
    // Each retained identity is updated once per accepted snapshot. Its
    // values cover a contiguous suffix of this one shared timeline.
    times: VecDeque<Instant>,
    series: HashMap<ProcessKey, VecDeque<u64>>,
}

pub struct Evidence {
    pub delta_bytes: i128,
    pub span_seconds: u64,
    pub increases: u8,
    pub sustained: bool,
}

impl Growth {
    pub fn observe(&mut self, s: &Snapshot, uid: u32) {
        if let Some(&last) = self.times.back() {
            let elapsed = s.begin.saturating_duration_since(last);
            if elapsed < Duration::from_secs(60) {
                return;
            }
            if elapsed > Duration::from_secs(90) {
                self.series.clear();
                self.times.clear();
            }
        }
        if self.times.len() == GROWTH_SAMPLES {
            self.times.pop_front();
        }
        self.times.push_back(s.begin);
        let mut rows: Vec<_> = s
            .rows
            .iter()
            .filter(|p| p.uid == Ok(uid) && p.key.reliable() && p.memory.is_ok())
            .collect();
        rows.sort_unstable_by_key(|p| {
            (
                !self.series.contains_key(&p.key),
                std::cmp::Reverse(p.memory.ok()),
                p.key.pid,
            )
        });
        self.series.retain(|key, _| {
            s.get(*key)
                .is_some_and(|p| p.uid == Ok(uid) && p.memory.is_ok())
        });
        for p in rows.into_iter().take(512) {
            let q = self
                .series
                .entry(p.key)
                .or_insert_with(|| VecDeque::with_capacity(GROWTH_SAMPLES));
            if q.len() == GROWTH_SAMPLES {
                q.pop_front();
            }
            q.push_back(p.memory.unwrap());
        }
    }
    pub fn summary(&self, key: ProcessKey) -> Option<Evidence> {
        if self.times.len() != GROWTH_SAMPLES {
            return None;
        }
        let q = self
            .series
            .get(&key)
            .filter(|q| q.len() == GROWTH_SAMPLES)?;
        let base = q[0];
        let now = q[GROWTH_SAMPLES - 1];
        let increases = q
            .iter()
            .zip(q.iter().skip(1))
            .filter(|(a, b)| b > a)
            .count() as u8; // At most ten adjacent pairs.
        let diff = now as i128 - base as i128;
        Some(Evidence {
            delta_bytes: diff,
            span_seconds: (self.times[GROWTH_SAMPLES - 1] - self.times[0]).as_secs(),
            increases,
            sustained: increases >= 8 && diff >= 64 * 1024 * 1024 && diff * 5 >= base as i128,
        })
    }
}
