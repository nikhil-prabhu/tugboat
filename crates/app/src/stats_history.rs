//! The Stats tab's figures: each sample with its rates, for the last few
//! minutes.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tugboat_engine::StatsSample;

/// How many points the charts keep: five minutes of Docker's one-second
/// samples.
pub const HISTORY_POINTS: usize = 300;

/// One sample, with its totals turned into rates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatsPoint {
    /// When it arrived, as seconds since the tab opened.
    pub at: f64,
    pub sample: StatsSample,
    /// Bytes a second since the sample before.
    pub received: f64,
    pub sent: f64,
    pub read: f64,
    pub written: f64,
}

pub struct StatsHistory {
    started: Instant,
    points: VecDeque<StatsPoint>,
    previous: Option<(Instant, StatsSample)>,
}

impl StatsHistory {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            points: VecDeque::new(),
            previous: None,
        }
    }

    pub fn push(&mut self, now: Instant, sample: StatsSample) {
        let rate = |now_total: u64, then_total: u64, elapsed: Duration| {
            let seconds = elapsed.as_secs_f64();
            // A total that went down was reset, by a restart: no rate.
            if seconds <= 0. || now_total < then_total {
                0.
            } else {
                (now_total - then_total) as f64 / seconds
            }
        };
        let (received, sent, read, written) = match &self.previous {
            Some((then, before)) => {
                let elapsed = now.saturating_duration_since(*then);
                (
                    rate(sample.network_received, before.network_received, elapsed),
                    rate(sample.network_sent, before.network_sent, elapsed),
                    rate(sample.disk_read, before.disk_read, elapsed),
                    rate(sample.disk_written, before.disk_written, elapsed),
                )
            }
            None => (0., 0., 0., 0.),
        };
        self.previous = Some((now, sample));
        self.points.push_back(StatsPoint {
            at: now.saturating_duration_since(self.started).as_secs_f64(),
            sample,
            received,
            sent,
            read,
            written,
        });
        if self.points.len() > HISTORY_POINTS {
            self.points.pop_front();
        }
    }

    /// Forget the rates' starting point, when the samples resume after the
    /// container was stopped.
    pub fn pause(&mut self) {
        self.previous = None;
    }

    pub fn points(&self) -> &VecDeque<StatsPoint> {
        &self.points
    }

    pub fn latest(&self) -> Option<&StatsPoint> {
        self.points.back()
    }
}

/// Bytes, in binary units as `docker stats` shows them: `512 B`,
/// `1.5 KiB`, `12.3 MiB`.
pub fn bytes(value: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = value.max(0.);
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(received: u64) -> StatsSample {
        StatsSample {
            cpu_percent: Some(1.),
            cpus: 1,
            memory_used: 1,
            memory_limit: 2,
            network_received: received,
            network_sent: 0,
            disk_read: 0,
            disk_written: 0,
            pids: Some(1),
        }
    }

    #[test]
    fn turns_totals_into_rates() {
        let start = Instant::now();
        let mut history = StatsHistory::new(start);
        history.push(start, sample(1_000));
        history.push(start + Duration::from_secs(2), sample(5_000));
        let latest = history.latest().expect("a point");
        assert_eq!(latest.received, 2_000.);
        assert_eq!(latest.at, 2.);
        // The first point has nothing to compare with.
        assert_eq!(history.points()[0].received, 0.);

        // A reset total, or a pause, gives no rate.
        history.push(start + Duration::from_secs(3), sample(10));
        assert_eq!(history.latest().map(|p| p.received), Some(0.));
        history.pause();
        history.push(start + Duration::from_secs(4), sample(99_999));
        assert_eq!(history.latest().map(|p| p.received), Some(0.));
    }

    #[test]
    fn keeps_five_minutes() {
        let start = Instant::now();
        let mut history = StatsHistory::new(start);
        for second in 0..HISTORY_POINTS as u64 + 10 {
            history.push(start + Duration::from_secs(second), sample(0));
        }
        assert_eq!(history.points().len(), HISTORY_POINTS);
        assert_eq!(history.points()[0].at, 10.);
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(bytes(512.), "512 B");
        assert_eq!(bytes(1536.), "1.5 KiB");
        assert_eq!(bytes(12.3 * 1024. * 1024.), "12.3 MiB");
    }
}
