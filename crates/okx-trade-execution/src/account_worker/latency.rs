//! Installation-local, bounded timing samples. Only the diagnostic reader
//! computes order statistics. The writer never sorts or allocates on append.
use super::{SqlTimingCounters, WriteDiagnostics, WriteSample};
use std::collections::VecDeque;

const WINDOW: usize = 1024;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct LatencyDistribution {
    pub count: usize,
    pub p50: Option<u64>,
    pub p95: Option<u64>,
    pub p99: Option<u64>,
    pub p99_9: Option<u64>,
    pub max: Option<u64>,
}

impl LatencyDistribution {
    fn from_samples(samples: impl Iterator<Item = u64>) -> Self {
        let mut values: Vec<_> = samples.collect();
        let count = values.len();
        if count == 0 {
            return Self::default();
        }
        values.sort_unstable();
        let rank = |per_mille: usize| Some(values[(count * per_mille).div_ceil(1000) - 1]);
        Self {
            count,
            p50: rank(500),
            p95: rank(950),
            p99: rank(990),
            p99_9: rank(999),
            max: values.last().copied(),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SqlLatencyWindow {
    pub capacity: usize,
    pub queue: LatencyDistribution,
    pub owner: LatencyDistribution,
    pub begin: LatencyDistribution,
    pub permission: LatencyDistribution,
    pub apply: LatencyDistribution,
    pub commit: LatencyDistribution,
}

pub(super) struct History {
    totals: WriteDiagnostics,
    jobs: VecDeque<(u64, u64)>,
    writes: VecDeque<WriteSample>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            totals: WriteDiagnostics::default(),
            jobs: VecDeque::with_capacity(WINDOW),
            writes: VecDeque::with_capacity(WINDOW),
        }
    }
}

impl History {
    pub(super) fn record_job(&mut self, wait: u64, owner: u64) {
        if self.jobs.len() == WINDOW {
            self.jobs.pop_front();
        }
        self.jobs.push_back((wait, owner));
    }

    pub(super) fn record_write(&mut self, sample: WriteSample) {
        self.totals.record(sample);
        if self.writes.len() == WINDOW {
            self.writes.pop_front();
        }
        self.writes.push_back(sample);
    }
}

impl SqlTimingCounters {
    pub(super) fn recent_timings(&self) -> (WriteDiagnostics, SqlLatencyWindow) {
        // Allocate before locking. No raw samples cross the diagnostic boundary.
        let mut jobs = Vec::with_capacity(WINDOW);
        let mut writes = Vec::with_capacity(WINDOW);
        let totals = {
            let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
            jobs.extend(history.jobs.iter().copied());
            writes.extend(history.writes.iter().copied());
            history.totals
        };
        let recent = SqlLatencyWindow {
            capacity: WINDOW,
            queue: LatencyDistribution::from_samples(jobs.iter().map(|j| j.0)),
            owner: LatencyDistribution::from_samples(jobs.iter().map(|j| j.1)),
            begin: LatencyDistribution::from_samples(writes.iter().map(|s| s.begin_us)),
            permission: LatencyDistribution::from_samples(writes.iter().map(|s| s.permission_us)),
            apply: LatencyDistribution::from_samples(writes.iter().map(|s| s.apply_us)),
            commit: LatencyDistribution::from_samples(writes.iter().filter_map(|s| s.commit_us)),
        };
        (totals, recent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_retains_zeroes_and_evicts_old_spikes() {
        let counters = SqlTimingCounters::default();
        let (_, empty) = counters.recent_timings();
        assert_eq!(empty.queue.max, None);
        let mut history = counters.history.lock().unwrap();
        history.record_job(u64::MAX, u64::MAX);
        for value in (0..WINDOW as u64).rev() {
            history.record_job(value, value * 2);
        }
        drop(history);
        let (_, recent) = counters.recent_timings();
        assert_eq!(recent.queue.count, WINDOW);
        assert_eq!(recent.queue.p50, Some(511));
        assert_eq!(recent.queue.p95, Some(972));
        assert_eq!(recent.queue.p99, Some(1013));
        assert_eq!(recent.queue.p99_9, Some(1022));
        assert_eq!(recent.queue.max, Some(1023));
        assert_eq!(recent.owner.max, Some(2046));
        assert_eq!(recent.commit.count, 0);
        assert_eq!(recent.commit.p95, None);
    }
}
