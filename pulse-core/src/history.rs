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

const GROWTH_LIMIT: usize = 512;

// One allocation for the active set instead of a separate deque per process.
// Only updated once per minute, so moving ten counters is cheaper than keeping
// hundreds of small allocations alive across samples.
struct Series {
    key: ProcessKey,
    values: [u64; GROWTH_SAMPLES],
    len: usize,
}
impl Series {
    fn push(&mut self, bytes: u64) {
        if self.len == GROWTH_SAMPLES {
            self.values.copy_within(1.., 0);
        } else {
            self.len += 1;
        }
        self.values[self.len - 1] = bytes;
    }
}

#[derive(Default)]
pub struct Growth {
    // Each retained identity is updated once per accepted snapshot. Its
    // values cover a contiguous suffix of this one shared timeline.
    times: VecDeque<Instant>,
    series: Vec<Series>, // sorted by full identity, not just PID
}

pub struct Evidence {
    pub first_bytes: u64,
    pub last_bytes: u64,
    pub min_bytes: u64,
    pub max_bytes: u64,
    pub delta_bytes: i128,
    pub span_seconds: u64,
    pub increases: u8,
    pub decreases: u8,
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
        // Keep eligible in-flight histories even when much larger processes
        // appear. Missing, unreadable and reused identities lose continuity.
        self.series.retain_mut(|entry| {
            let Some(bytes) = s
                .get(entry.key)
                .filter(|p| p.uid == Ok(uid))
                .and_then(|p| p.memory.ok())
            else {
                return false;
            };
            entry.push(bytes);
            true
        });
        let room = GROWTH_LIMIT - self.series.len();
        if room == 0 {
            return;
        }
        let mut candidates: Vec<_> = s
            .rows
            .iter()
            .filter(|p| {
                p.uid == Ok(uid)
                    && p.key.reliable()
                    && p.memory.is_ok()
                    && self.find(p.key).is_none()
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        candidates.sort_unstable_by_key(|p| (std::cmp::Reverse(p.memory.unwrap()), p.key.pid));
        self.series.reserve_exact(candidates.len().min(room));
        for p in candidates.into_iter().take(room) {
            let mut entry = Series {
                key: p.key,
                values: [0; GROWTH_SAMPLES],
                len: 0,
            };
            entry.push(p.memory.unwrap());
            self.series.push(entry);
        }
        self.series.sort_unstable_by_key(|entry| entry.key);
    }
    fn find(&self, key: ProcessKey) -> Option<&Series> {
        self.series
            .binary_search_by_key(&key, |entry| entry.key)
            .ok()
            .map(|index| &self.series[index])
    }
    pub fn summary(&self, key: ProcessKey) -> Option<Evidence> {
        if self.times.len() != GROWTH_SAMPLES {
            return None;
        }
        let q = &self
            .find(key)
            .filter(|entry| entry.len == GROWTH_SAMPLES)?
            .values;
        let first_bytes = q[0];
        let mut last_bytes = first_bytes;
        let mut min_bytes = first_bytes;
        let mut max_bytes = first_bytes;
        let mut increases = 0;
        let mut decreases = 0;
        for &bytes in q.iter().skip(1) {
            min_bytes = min_bytes.min(bytes);
            max_bytes = max_bytes.max(bytes);
            increases += u8::from(bytes > last_bytes);
            decreases += u8::from(bytes < last_bytes);
            last_bytes = bytes;
        }
        let diff = last_bytes as i128 - first_bytes as i128;
        Some(Evidence {
            first_bytes,
            last_bytes,
            min_bytes,
            max_bytes,
            delta_bytes: diff,
            span_seconds: (self.times[GROWTH_SAMPLES - 1] - self.times[0]).as_secs(),
            increases,
            decreases,
            sustained: increases >= 8
                && diff >= 64 * 1024 * 1024
                && diff * 5 >= first_bytes as i128,
        })
    }
}
