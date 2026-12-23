//! Performance aggregation that outlives a run, one layer above
//! `mem_tracking`'s per-run allocator groups.
//!
//! `mem_tracking::snapshot()` is empty once a run ends, because its groups drop
//! with the run's future. This module samples that snapshot while a run is in
//! flight and freezes a [`PerformanceReport`] when the run finishes, so a UI can
//! keep showing the numbers afterwards.
//!
//! # Key
//!
//! Live and recent entries are keyed by `workflow_id`, the same key
//! `mem_tracking` uses. Concurrent runs of one workflow id share one live entry:
//! the later run replaces the earlier one's entry, and each run still writes
//! its own report when it ends. A caller that needs a per-execution identity
//! (the `performance_reports` table) supplies its own row id when it persists.
//!
//! # Metric
//!
//! Allocator-attributed bytes from `mem_tracking`, not process RSS.
//! [`PerformanceReport`] is flat because only one metric is collected.
//!
//! # Status
//!
//! [`PerfStatus`] reuses `run_history`'s status values. A run dropped before it
//! finishes (task abort, host shutdown) writes no report.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use once_cell::sync::Lazy;
use tokio::time::Duration;

const SAMPLE_INTERVAL_MS: u64 = 150;

/// Past this many samples a run's `history` is halved (every second sample
/// dropped), which bounds memory regardless of run length.
const MAX_HISTORY_SAMPLES: usize = 512;

/// Most workflows kept in [`RECENT`]. Storing a report for a new workflow at
/// the limit evicts the report that finished longest ago.
const MAX_RECENT_REPORTS: usize = 256;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The `status` values `run_history` writes for a finished run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerfStatus {
    Running,
    Success,
    Failed,
}

impl PerfStatus {
    /// The matching `run_history` `status` column string.
    pub fn as_db_str(self) -> &'static str {
        match self {
            PerfStatus::Running => "running",
            PerfStatus::Success => "success",
            PerfStatus::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct HistorySample {
    pub at_ms: u64,
    pub bytes: u64,
}

/// A performance profile for one workflow execution. Immutable once built, so
/// it can be handed to any caller without synchronization.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PerformanceReport {
    pub workflow_id: String,
    pub status: PerfStatus,
    pub started_at_ms: u64,
    /// Completion time when `status != Running`. For a live snapshot
    /// (`Running`) it is the time the reading was taken.
    pub finished_at_ms: u64,
    pub duration_ms: u64,
    pub sampling_interval_ms: u64,
    pub baseline_bytes: u64,
    pub final_bytes: u64,
    pub peak_bytes: u64,
    pub peak_at_ms: u64,
    pub minimum_bytes: u64,
    pub average_bytes: u64,
    /// Signed: a run can end below its baseline when a node frees a buffer it
    /// allocated earlier in the run.
    pub delta_bytes: i64,
    pub sample_count: u64,
    pub history: Vec<HistorySample>,
}

/// Mutable counterpart of [`PerformanceReport`], held in [`LIVE`] while a run
/// is in flight.
struct LiveState {
    started_at_ms: u64,
    baseline_bytes: u64,
    current_bytes: AtomicU64,
    peak_bytes: AtomicU64,
    peak_at_ms: AtomicU64,
    minimum_bytes: AtomicU64,
    sum_bytes: AtomicU64,
    sample_count: AtomicU64,
    history: Mutex<Vec<HistorySample>>,
}

impl LiveState {
    fn new(baseline_bytes: u64) -> Self {
        let started_at_ms = now_ms();
        Self {
            started_at_ms,
            baseline_bytes,
            current_bytes: AtomicU64::new(baseline_bytes),
            peak_bytes: AtomicU64::new(baseline_bytes),
            peak_at_ms: AtomicU64::new(started_at_ms),
            minimum_bytes: AtomicU64::new(baseline_bytes),
            sum_bytes: AtomicU64::new(baseline_bytes),
            // The baseline reading is sample #1, so a run shorter than one
            // sampling period still has a non-empty series.
            sample_count: AtomicU64::new(1),
            history: Mutex::new(vec![HistorySample { at_ms: started_at_ms, bytes: baseline_bytes }]),
        }
    }

    fn record(&self, bytes: u64, at_ms: u64) {
        self.current_bytes.store(bytes, Ordering::Relaxed);
        self.sum_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.sample_count.fetch_add(1, Ordering::Relaxed);

        let mut prev_peak = self.peak_bytes.load(Ordering::Relaxed);
        while bytes > prev_peak {
            match self.peak_bytes.compare_exchange_weak(
                prev_peak, bytes, Ordering::Relaxed, Ordering::Relaxed,
            ) {
                Ok(_) => { self.peak_at_ms.store(at_ms, Ordering::Relaxed); break; }
                Err(actual) => prev_peak = actual,
            }
        }
        let mut prev_min = self.minimum_bytes.load(Ordering::Relaxed);
        while bytes < prev_min {
            match self.minimum_bytes.compare_exchange_weak(
                prev_min, bytes, Ordering::Relaxed, Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => prev_min = actual,
            }
        }

        let mut hist = self.history.lock().unwrap_or_else(|e| e.into_inner());
        hist.push(HistorySample { at_ms, bytes });
        if hist.len() > MAX_HISTORY_SAMPLES {
            let halved: Vec<HistorySample> = hist.iter().step_by(2).copied().collect();
            *hist = halved;
        }
    }

    /// Builds a report from the current counters.
    fn report(&self, workflow_id: &str, status: PerfStatus, finished_at_ms: u64) -> PerformanceReport {
        let sample_count = self.sample_count.load(Ordering::Relaxed);
        let final_bytes = self.current_bytes.load(Ordering::Relaxed);
        PerformanceReport {
            workflow_id: workflow_id.to_string(),
            status,
            started_at_ms: self.started_at_ms,
            finished_at_ms,
            duration_ms: finished_at_ms.saturating_sub(self.started_at_ms),
            sampling_interval_ms: SAMPLE_INTERVAL_MS,
            baseline_bytes: self.baseline_bytes,
            final_bytes,
            peak_bytes: self.peak_bytes.load(Ordering::Relaxed),
            peak_at_ms: self.peak_at_ms.load(Ordering::Relaxed),
            minimum_bytes: self.minimum_bytes.load(Ordering::Relaxed),
            average_bytes: self.sum_bytes.load(Ordering::Relaxed) / sample_count.max(1),
            delta_bytes: final_bytes as i64 - self.baseline_bytes as i64,
            sample_count,
            history: self.history.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

static LIVE: Lazy<DashMap<String, Arc<LiveState>>> = Lazy::new(DashMap::new);
static RECENT: Lazy<DashMap<String, PerformanceReport>> = Lazy::new(DashMap::new);

/// Holds a run's [`LIVE`] entry. Dropping it removes the entry, but only if it
/// is still this run's, so a dropped `monitor_run` future (task abort, host
/// shutdown) cannot leave a phantom running workflow behind.
struct LiveGuard {
    workflow_id: String,
    live: Arc<LiveState>,
}

impl LiveGuard {
    fn register(workflow_id: String, live: Arc<LiveState>) -> Self {
        LIVE.insert(workflow_id.clone(), Arc::clone(&live));
        Self { workflow_id, live }
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        LIVE.remove_if(&self.workflow_id, |_, current| Arc::ptr_eq(current, &self.live));
    }
}

/// Live allocator bytes (run group plus its node groups) for one workflow, from
/// `mem_tracking::snapshot()`. `0` both when the workflow is not running and
/// when it has allocated nothing yet; callers only ask while a run is in flight.
fn total_live_bytes_for(workflow_id: &str) -> u64 {
    crate::mem_tracking::snapshot()
        .into_iter()
        .find(|r| r.workflow_id == workflow_id)
        .map(|r| {
            let nodes_total: i64 = r.nodes.iter().map(|n| n.live_bytes).sum();
            (r.live_bytes + nodes_total).max(0) as u64
        })
        .unwrap_or(0)
}

/// Runs `inner` to completion, sampling `workflow_id`'s live bytes about every
/// [`SAMPLE_INTERVAL_MS`], then stores a frozen [`PerformanceReport`].
///
/// `status_of` maps `inner`'s output to the report's [`PerfStatus`], since a
/// generic `T` cannot be inspected here. The sampler runs inside this future
/// via `select!` rather than a spawned task, so `F` need not be `'static`.
pub async fn monitor_run<F, T>(
    workflow_id: String,
    inner: F,
    status_of: impl FnOnce(&T) -> PerfStatus,
) -> T
where
    F: Future<Output = T> + Send,
{
    let baseline = total_live_bytes_for(&workflow_id);
    let live = Arc::new(LiveState::new(baseline));
    let _guard = LiveGuard::register(workflow_id.clone(), Arc::clone(&live));

    tokio::pin!(inner);
    let mut ticker = tokio::time::interval(Duration::from_millis(SAMPLE_INTERVAL_MS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick of a tokio interval resolves immediately; consume it so
    // the baseline sample is not counted twice.
    ticker.tick().await;

    let output = loop {
        tokio::select! {
            biased;
            out = &mut inner => break out,
            _ = ticker.tick() => {
                let bytes = total_live_bytes_for(&workflow_id);
                live.record(bytes, now_ms());
            }
        }
    };

    store_recent(live.report(&workflow_id, status_of(&output), now_ms()));
    output
}

fn store_recent(report: PerformanceReport) {
    if RECENT.len() >= MAX_RECENT_REPORTS && !RECENT.contains_key(&report.workflow_id) {
        let oldest = RECENT
            .iter()
            .min_by_key(|e| e.value().finished_at_ms)
            .map(|e| e.key().clone());
        if let Some(key) = oldest {
            RECENT.remove(&key);
        }
    }
    RECENT.insert(report.workflow_id.clone(), report);
}

/// The workflow's most recently finished report, or `None` until one run of it
/// has finished since process start (or since [`clear_recent`]). Repeated
/// calls return the same report until the next run replaces it.
pub fn get_recent_report(workflow_id: &str) -> Option<PerformanceReport> {
    RECENT.get(workflow_id).map(|r| r.clone())
}

/// Drops the stored report for `workflow_id`. A no-op when none is stored.
pub fn clear_recent(workflow_id: &str) {
    RECENT.remove(workflow_id);
}

/// A point-in-time read of a run in progress, or `None` if `workflow_id` is not
/// running. Not called inside this crate; exposed for a live view.
pub fn get_live_snapshot(workflow_id: &str) -> Option<PerformanceReport> {
    let live = LIVE.get(workflow_id)?;
    Some(live.report(workflow_id, PerfStatus::Running, now_ms()))
}

/// A point-in-time read of every workflow in progress.
pub fn all_live_snapshots() -> Vec<PerformanceReport> {
    LIVE.iter()
        .map(|entry| entry.value().report(entry.key(), PerfStatus::Running, now_ms()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each test uses its own workflow id, so concurrent tests never share a
    // `LIVE` or `RECENT` entry.

    #[test]
    fn live_state_record_tracks_peak_minimum_average_and_bounds_history() {
        let state = LiveState::new(100);
        state.record(150, 1000); // peak
        state.record(50, 2000);  // minimum
        state.record(120, 3000);

        assert_eq!(state.peak_bytes.load(Ordering::Relaxed), 150);
        assert_eq!(state.peak_at_ms.load(Ordering::Relaxed), 1000);
        assert_eq!(state.minimum_bytes.load(Ordering::Relaxed), 50);
        // 4 samples total: baseline(100) + 150 + 50 + 120 = 420 / 4 = 105.
        assert_eq!(state.sample_count.load(Ordering::Relaxed), 4);
        assert_eq!(state.sum_bytes.load(Ordering::Relaxed), 420);

        // History is halved past the cap while the aggregate counters stay exact.
        for i in 0..(MAX_HISTORY_SAMPLES * 2) {
            state.record(100, 4000 + i as u64);
        }
        let hist_len = state.history.lock().unwrap().len();
        assert!(
            hist_len <= MAX_HISTORY_SAMPLES,
            "history must stay bounded, got {hist_len}"
        );
        assert!(hist_len > 0, "downsampling must never empty the series");
        assert_eq!(state.peak_bytes.load(Ordering::Relaxed), 150, "peak survives history downsampling");
    }

    #[tokio::test]
    async fn monitor_run_freezes_a_report_that_survives_after_completion() {
        let wf = "wf_perfmon_freeze_test".to_string();

        assert!(get_recent_report(&wf).is_none(), "nothing has run yet");

        let output = monitor_run(wf.clone(), async { 42 }, |v: &i32| {
            if *v == 42 { PerfStatus::Success } else { PerfStatus::Failed }
        }).await;
        assert_eq!(output, 42);

        let report = get_recent_report(&wf).expect("report must be stored once the run finishes");
        assert_eq!(report.status, PerfStatus::Success);
        assert!(report.finished_at_ms >= report.started_at_ms);
        assert!(report.sample_count >= 1, "baseline reading alone counts as sample #1");

        let report_again = get_recent_report(&wf).expect("must not vanish on a second read");
        assert_eq!(report_again.started_at_ms, report.started_at_ms);

        // And the live-in-progress view must be gone now that it's done.
        assert!(get_live_snapshot(&wf).is_none(), "run is finished, not in LIVE anymore");
    }

    #[tokio::test]
    async fn monitor_run_maps_failure_via_status_of_and_unknown_workflow_reports_none() {
        let wf = "wf_perfmon_failure_test".to_string();
        let unrelated = "wf_perfmon_never_run".to_string();

        let _ = monitor_run(wf.clone(), async { Err::<(), &str>("boom") }, |r: &Result<(), &str>| {
            match r { Ok(_) => PerfStatus::Success, Err(_) => PerfStatus::Failed }
        }).await;

        let report = get_recent_report(&wf).expect("report must be stored regardless of outcome");
        assert_eq!(report.status, PerfStatus::Failed);

        assert!(get_recent_report(&unrelated).is_none(), "a workflow that never ran has no report");
        assert!(get_live_snapshot(&unrelated).is_none(), "a workflow that never ran isn't live either");
    }

    #[tokio::test]
    async fn monitor_run_samples_periodically_while_the_run_is_still_in_progress() {
        let wf = "wf_perfmon_periodic_test".to_string();
        // Spans more than two sampling ticks.
        monitor_run(wf.clone(), async {
            tokio::time::sleep(Duration::from_millis(340)).await;
        }, |_: &()| PerfStatus::Success).await;

        let report = get_recent_report(&wf).expect("report must be stored");
        assert!(
            report.sample_count >= 2,
            "a run spanning >1 tick must sample more than just the baseline, got {}",
            report.sample_count
        );
    }

    #[tokio::test]
    async fn all_live_snapshots_reports_every_running_workflow_and_excludes_finished_ones() {
        let wf_a = "wf_perfmon_all_live_a".to_string();
        let wf_b = "wf_perfmon_all_live_b".to_string();
        let wf_done = "wf_perfmon_all_live_done".to_string();

        monitor_run(wf_done.clone(), async {}, |_: &()| PerfStatus::Success).await;

        let (_, _) = tokio::join!(
            monitor_run(wf_a.clone(), async {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }, |_: &()| PerfStatus::Success),
            monitor_run(wf_b.clone(), async {
                // Bounded retry so a broken read fails instead of hanging.
                let mut snapshots = Vec::new();
                let mut found = false;
                for _ in 0..50 {
                    snapshots = all_live_snapshots();
                    if snapshots.iter().any(|r| r.workflow_id == wf_a)
                        && snapshots.iter().any(|r| r.workflow_id == wf_b) {
                        found = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert!(found, "both wf_a and wf_b must appear in an all-live read within 500ms");
                assert!(
                    snapshots.iter().all(|r| r.workflow_id != wf_done),
                    "a finished workflow must not appear in an all-live read"
                );
                assert!(
                    snapshots.iter().all(|r| r.status == PerfStatus::Running),
                    "every entry from an all-live read must report Running"
                );
            }, |_: &()| PerfStatus::Success),
        );

        let after = all_live_snapshots();
        assert!(after.iter().all(|r| r.workflow_id != wf_a && r.workflow_id != wf_b));
    }

    #[tokio::test]
    async fn clear_recent_removes_a_stored_report() {
        let wf = "wf_perfmon_clear_test".to_string();
        monitor_run(wf.clone(), async {}, |_: &()| PerfStatus::Success).await;
        assert!(get_recent_report(&wf).is_some());

        clear_recent(&wf);
        assert!(get_recent_report(&wf).is_none());

        clear_recent(&wf);
    }

    #[tokio::test]
    async fn dropping_monitor_run_mid_run_removes_the_live_entry_and_writes_no_report() {
        let wf = "wf_perfmon_drop_test".to_string();
        let run = monitor_run(wf.clone(), std::future::pending::<()>(), |_: &()| PerfStatus::Success);

        let outcome = tokio::time::timeout(Duration::from_millis(50), run).await;

        assert!(outcome.is_err(), "the pending run must not finish");
        assert!(get_live_snapshot(&wf).is_none(), "a dropped run must not stay live");
        assert!(get_recent_report(&wf).is_none(), "a dropped run writes no report");
    }

    #[test]
    fn recent_reports_are_bounded_and_the_oldest_finished_is_evicted() {
        let report = |i: usize| {
            LiveState::new(0).report(&format!("wf_perfmon_cap_{i}"), PerfStatus::Success, i as u64)
        };
        for i in 0..=MAX_RECENT_REPORTS {
            store_recent(report(i));
        }

        assert!(get_recent_report("wf_perfmon_cap_0").is_none(), "oldest report is evicted");
        assert!(get_recent_report(&format!("wf_perfmon_cap_{MAX_RECENT_REPORTS}")).is_some());

        for i in 0..=MAX_RECENT_REPORTS {
            clear_recent(&format!("wf_perfmon_cap_{i}"));
        }
    }
}
