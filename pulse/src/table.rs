//! Reuse formatted readings while CPUI revisits the visible cells.
use super::{amount, bytes, power, rate};
use pulse_core::{Column, Missing, Process, reason};
use std::net::IpAddr;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Value {
    Integer(i64),
    Decimal(f64),
    Bytes(u64),
    Energy(u64),
    Power(f64),
    Amount(u64),
    Rate(f64),
    Time(u64),
    Address(IpAddr),
}

impl Value {
    // Names, users and dates can change when a lookup completes or the
    // local time zone changes. Don't cache those.
    pub fn metric(p: &Process, col: Column) -> Option<Self> {
        Some(match col {
            Column::Threads => Self::Integer(p.threads.ok()?.into()),
            Column::Cpu => Self::Decimal(p.cpu.ok()?),
            Column::Memory => Self::Bytes(p.memory.ok()?),
            Column::Rss => Self::Bytes(p.rss.ok()?),
            Column::Energy => Self::Energy(col.counter(p).ok()?),
            Column::Power => Self::Power(col.rate(p).ok()?),
            Column::Wakes => Self::Decimal(col.rate(p).ok()?),
            Column::Read | Column::Write | Column::Received | Column::Sent => {
                Self::Amount(col.counter(p).ok()?)
            }
            Column::ReadRate | Column::WriteRate | Column::Download | Column::Upload => {
                Self::Rate(col.rate(p).ok()?)
            }
            Column::Time => Self::Time(p.cpu_ns.ok()? / 10_000_000),
            Column::Name | Column::User | Column::Start | Column::Pid | Column::Parent => {
                return None;
            }
        })
    }

    pub fn format(self) -> String {
        match self {
            Self::Integer(n) => n.to_string(),
            Self::Decimal(n) => format!("{n:.1}"),
            Self::Bytes(n) => bytes(n),
            Self::Energy(n) => format!("{:.2} J", n as f64 / 1e9),
            Self::Power(n) => power(n),
            Self::Amount(n) => amount(n),
            Self::Rate(n) => rate(n),
            Self::Time(n) => format!("{}:{:02}.{:02}", n / 6000, n / 100 % 60, n % 100),
            Self::Address(ip) => ip.to_string(),
        }
    }
}

// Position is only a hint. Compare the actual input, never a PID or row
// index: sorting, filtering, regrouping and PID reuse require no invalidation.
#[derive(Default)]
pub(super) struct Labels {
    cells: Vec<(Value, String)>,
    next: usize,
}

impl Labels {
    pub fn begin(&mut self) {
        self.next = 0;
    }

    pub fn metric(&mut self, p: &Process, col: Column) -> &str {
        match Value::metric(p, col) {
            Some(v) => self.text(v),
            None if reason(p, col) == Some(Missing::Baseline) => "采样中",
            None => "—",
        }
    }

    pub fn text(&mut self, value: Value) -> &str {
        // Bound storage even with a very large screen or a long scroll.
        let i = self.next % 512;
        self.next += 1;
        if i == self.cells.len() {
            self.cells.push((value, value.format()));
        } else if self.cells[i].0 != value {
            self.cells[i] = (value, value.format());
        }
        &self.cells[i].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_requires_the_same_value_and_format_and_stays_bounded() {
        let mut labels = Labels::default();
        let ip = Value::Address("2001:db8::1".parse().unwrap());
        for _ in 0..3 {
            labels.begin();
            assert_eq!(labels.text(Value::Bytes(4096)), "4 KiB");
            assert_eq!(labels.text(ip), "2001:db8::1");
        }
        labels.begin();
        assert_eq!(labels.text(Value::Amount(4096)), "4.0 KiB");
        assert_eq!(
            labels.text(Value::Address("127.0.0.1".parse().unwrap())),
            "127.0.0.1"
        );
        for i in 0..2048 {
            assert_eq!(labels.text(Value::Integer(i)), i.to_string());
        }
        assert_eq!(labels.cells.len(), 512);
    }
}
