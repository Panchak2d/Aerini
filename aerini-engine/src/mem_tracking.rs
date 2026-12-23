//! Per-workflow / per-node live memory attribution.
//!
//! Every run and every node execution registers an allocation group. The
//! global tracker credits each allocation and free to its group's live-byte
//! counter, and [`snapshot`] reads those counters. Tracking is enabled only
//! while at least one group is alive, so an idle process pays nothing.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use once_cell::sync::Lazy;
use tracking_allocator::{
    AllocationGroupId, AllocationGroupToken, AllocationRegistry, AllocationTracker,
};

// ── Group metadata ──────────────────────────────────────────────────────────

/// What a tracked allocation group represents. `snake_case` on the wire so
/// the frontend can match it directly without a translation table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Run,
    Node,
}

/// Static description of one registered group, set once at registration.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GroupMeta {
    pub kind: GroupKind,
    pub workflow_id: String,
    /// `None` for a `Run` group; `Some(node_id)` for a `Node` group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type_id: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub started_at_ms: u64,
}

impl GroupMeta {
    pub fn run(workflow_id: String) -> Self {
        Self {
            kind: GroupKind::Run,
            workflow_id,
            node_id: None,
            node_type_id: None,
            started_at_ms: now_ms(),
        }
    }

    pub fn node(workflow_id: String, node_id: String, node_type_id: String) -> Self {
        Self {
            kind: GroupKind::Node,
            workflow_id,
            node_id: Some(node_id),
            node_type_id: Some(node_type_id),
            started_at_ms: now_ms(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct GroupEntry {
    meta: GroupMeta,
    /// Signed so an unmatched free shows up as a negative number instead of
    /// wrapping; [`snapshot`] clamps it to 0 for readers.
    live_bytes: AtomicI64,
}

// ── Live registry ───────────────────────────────────────────────────────────

/// Every live group, keyed by the id `tracking-allocator` assigned it.
static GROUPS: Lazy<DashMap<AllocationGroupId, GroupEntry>> = Lazy::new(DashMap::new);

/// Count of live [`TrackedGroup`]s, gating `enable_tracking`/`disable_tracking`.
/// A mutex rather than an atomic so the count change and the toggle happen as
/// one step: otherwise a 1→0 and a 0→1 racing could leave tracking off while a
/// group is alive. Touched once per run and per node, never per allocation.
static TRACKING_GATE: Mutex<i64> = Mutex::new(0);

fn acquire_tracking() {
    let mut count = TRACKING_GATE.lock().unwrap_or_else(|e| e.into_inner());
    *count += 1;
    if *count == 1 {
        AllocationRegistry::enable_tracking();
    }
}

fn release_tracking() {
    let mut count = TRACKING_GATE.lock().unwrap_or_else(|e| e.into_inner());
    *count -= 1;
    if *count <= 0 {
        *count = 0;
        AllocationRegistry::disable_tracking();
    }
}

// ── Tracker ──────────────────────────────────────────────────────────────────

struct Tracker;

// The hooks run inside the allocator, including for allocations `GROUPS`
// itself makes while a thread holds one of its shard locks (a growing insert,
// a remove, a `snapshot` iteration). A blocking lookup there would wait on a
// lock the same thread already holds, so both hooks use `try_get` and skip an
// allocation whose shard is locked. The skipped bytes leave that group's
// counter slightly off; `snapshot` clamps it at 0.
impl AllocationTracker for Tracker {
    fn allocated(
        &self,
        _addr: usize,
        _object_size: usize,
        wrapped_size: usize,
        group_id: AllocationGroupId,
    ) {
        if group_id == AllocationGroupId::ROOT {
            return;
        }
        if let Some(entry) = GROUPS.try_get(&group_id).try_unwrap() {
            entry.live_bytes.fetch_add(wrapped_size as i64, Ordering::Relaxed);
        }
    }

    fn deallocated(
        &self,
        _addr: usize,
        _object_size: usize,
        wrapped_size: usize,
        source_group_id: AllocationGroupId,
        _current_group_id: AllocationGroupId,
    ) {
        // Debited to the group that allocated the block, not the group active
        // at free time, so a `Vec` that outlives its node is still accounted
        // to the node that created it.
        if source_group_id == AllocationGroupId::ROOT {
            return;
        }
        if let Some(entry) = GROUPS.try_get(&source_group_id).try_unwrap() {
            entry.live_bytes.fetch_sub(wrapped_size as i64, Ordering::Relaxed);
        }
    }
}

/// Installs the global tracker. Call once at process startup, before any
/// workflow runs. A second call is ignored.
pub fn install() {
    let _ = AllocationRegistry::set_global_tracker(Tracker);
}

// ── RAII group handle ───────────────────────────────────────────────────────

/// Owns one registered allocation group: registering inserts it into
/// [`GROUPS`] and bumps [`TRACKING_GATE`]; dropping reverses both. Not
/// `Clone`. A retry makes a fresh group per attempt (from a cloned
/// [`GroupMeta`]) so attempts are reported separately.
pub struct TrackedGroup {
    id: AllocationGroupId,
    token: AllocationGroupToken,
}

impl TrackedGroup {
    /// `None` only when the allocation-group id space is exhausted. The caller
    /// then runs untracked rather than failing a run over a diagnostic.
    fn register(meta: GroupMeta) -> Option<Self> {
        let token = AllocationGroupToken::register()?;
        let id = token.id();
        GROUPS.insert(id.clone(), GroupEntry { meta, live_bytes: AtomicI64::new(0) });
        acquire_tracking();
        Some(Self { id, token })
    }
}

impl Drop for TrackedGroup {
    fn drop(&mut self) {
        GROUPS.remove(&self.id);
        release_tracking();
    }
}

// ── Future wrapper ──────────────────────────────────────────────────────────

/// Enters the group's token for the duration of each `poll()` and leaves it
/// before returning, which stays correct when tokio moves the future between
/// worker threads.
///
/// `inner` is boxed because the wrapped futures borrow local data and are not
/// `'static`; boxing keeps the struct `Unpin`, so `poll` needs no `unsafe`
/// pin projection. The one allocation happens per run or node execution.
pub struct TrackedFuture<'a, T> {
    group: TrackedGroup,
    inner: Pin<Box<dyn Future<Output = T> + Send + 'a>>,
}

impl<'a, T> Future for TrackedFuture<'a, T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        // Two disjoint field borrows; a `&mut self` helper would borrow the
        // whole struct and conflict.
        let this = self.get_mut();
        let _guard = this.group.token.enter();
        this.inner.as_mut().poll(cx)
    }
}

/// Runs `inner` under a freshly registered group described by `meta`. If
/// registration fails, `inner` still runs, just without attribution.
pub async fn run_tracked<'a, F>(meta: GroupMeta, inner: F) -> F::Output
where
    F: Future + Send + 'a,
{
    match TrackedGroup::register(meta) {
        Some(group) => {
            let tracked: TrackedFuture<'a, F::Output> =
                TrackedFuture { group, inner: Box::pin(inner) };
            tracked.await
        }
        None => inner.await,
    }
}

// ── Query surface ───────────────────────────────────────────────────────────

/// One workflow's live memory data, with its node executions nested
/// underneath. Returned by [`snapshot`]; serialized as the
/// `get_memory_breakdown` command response and the periodic
/// `memory-breakdown` event payload.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RunBreakdown {
    pub workflow_id: String,
    pub started_at_ms: u64,
    /// Bytes held by the run's own group: executor bookkeeping outside any
    /// node execution. Excludes node bytes; sum `nodes[*].live_bytes` for a
    /// whole-run total.
    pub live_bytes: i64,
    pub nodes: Vec<NodeBreakdown>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeBreakdown {
    pub node_id: String,
    pub node_type_id: String,
    pub started_at_ms: u64,
    pub live_bytes: i64,
}

/// Every workflow currently running in this process, each with its executing
/// nodes nested underneath, ordered by start time.
///
/// Concurrent runs of one `workflow_id` are merged into a single entry (bytes
/// summed, earliest start time, all nodes). A node group is attributed to its
/// run by `workflow_id` alone, so the runs cannot be told apart.
///
/// A node's group covers only its own `Node::execute()` call; data handed to
/// the next node is attributed to whichever group is active when it is
/// copied. Read `live_bytes` as "memory this call holds right now", not as
/// strict causal attribution.
pub fn snapshot() -> Vec<RunBreakdown> {
    let mut runs: std::collections::HashMap<String, RunBreakdown> = std::collections::HashMap::new();
    let mut nodes: Vec<(String, NodeBreakdown)> = Vec::new();

    for entry in GROUPS.iter() {
        let meta = &entry.value().meta;
        let live_bytes = entry.value().live_bytes.load(Ordering::Relaxed).max(0);
        match meta.kind {
            GroupKind::Run => {
                let run = runs.entry(meta.workflow_id.clone()).or_insert_with(|| RunBreakdown {
                    workflow_id: meta.workflow_id.clone(),
                    started_at_ms: meta.started_at_ms,
                    live_bytes: 0,
                    nodes: Vec::new(),
                });
                run.started_at_ms = run.started_at_ms.min(meta.started_at_ms);
                run.live_bytes += live_bytes;
            }
            GroupKind::Node => nodes.push((
                meta.workflow_id.clone(),
                NodeBreakdown {
                    node_id: meta.node_id.clone().unwrap_or_default(),
                    node_type_id: meta.node_type_id.clone().unwrap_or_default(),
                    started_at_ms: meta.started_at_ms,
                    live_bytes,
                },
            )),
        }
    }

    // A node group is normally outlived by its run group. A run can still end
    // between two shard reads of the pass above, so a node whose run was not
    // seen is shown under a zero-byte run instead of being dropped.
    nodes.sort_by(|a, b| {
        a.1.started_at_ms.cmp(&b.1.started_at_ms).then_with(|| a.1.node_id.cmp(&b.1.node_id))
    });
    for (workflow_id, node) in nodes {
        runs.entry(workflow_id.clone())
            .or_insert_with(|| RunBreakdown {
                workflow_id,
                started_at_ms: node.started_at_ms,
                live_bytes: 0,
                nodes: Vec::new(),
            })
            .nodes
            .push(node);
    }

    let mut result: Vec<RunBreakdown> = runs.into_values().collect();
    result.sort_by(|a, b| {
        a.started_at_ms.cmp(&b.started_at_ms).then_with(|| a.workflow_id.cmp(&b.workflow_id))
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn registering_and_dropping_a_group_updates_the_gate() {
        let _serial = TEST_SERIAL.blocking_lock();
        let baseline = *TRACKING_GATE.lock().unwrap();
        {
            let _g = TrackedGroup::register(GroupMeta::run("wf_test_gate".to_string()))
                .expect("registration should not fail in a fresh process");
            assert_eq!(*TRACKING_GATE.lock().unwrap(), baseline + 1);
        }
        assert_eq!(*TRACKING_GATE.lock().unwrap(), baseline);
    }

    #[test]
    fn nested_run_and_node_groups_both_appear_in_snapshot_and_join_by_workflow_id() {
        let _serial = TEST_SERIAL.blocking_lock();
        let run_group = TrackedGroup::register(GroupMeta::run("wf_snap".to_string()))
            .expect("run group registration should not fail");
        let node_group = TrackedGroup::register(GroupMeta::node(
            "wf_snap".to_string(), "n1".to_string(), "http".to_string(),
        )).expect("node group registration should not fail");

        let snap = snapshot();
        let run = snap.iter().find(|r| r.workflow_id == "wf_snap")
            .expect("wf_snap run should be present while its group is alive");
        assert_eq!(run.nodes.len(), 1, "node group should nest under its run, not appear as an orphan");
        assert_eq!(run.nodes[0].node_id, "n1");
        assert_eq!(run.nodes[0].node_type_id, "http");

        drop(node_group);
        drop(run_group);
        let snap_after = snapshot();
        assert!(
            snap_after.iter().all(|r| r.workflow_id != "wf_snap"),
            "run should disappear from the snapshot once its group drops"
        );
    }

    #[test]
    fn live_bytes_credited_to_allocating_group_not_currently_active_group_on_dealloc() {
        // Calls the tracker directly: the test binary installs no global allocator.
        let _serial = TEST_SERIAL.blocking_lock();
        let group = TrackedGroup::register(GroupMeta::run("wf_dealloc".to_string()))
            .expect("registration should not fail");
        let tracker = Tracker;
        tracker.allocated(0x1000, 64, 64, group.id.clone());
        assert_eq!(
            GROUPS.get(&group.id).unwrap().live_bytes.load(Ordering::Relaxed),
            64
        );

        let other = TrackedGroup::register(GroupMeta::run("wf_other".to_string()))
            .expect("registration should not fail");
        tracker.deallocated(0x1000, 64, 64, group.id.clone(), other.id.clone());
        assert_eq!(
            GROUPS.get(&group.id).unwrap().live_bytes.load(Ordering::Relaxed),
            0,
            "dealloc must debit the source group, not whatever group is currently active"
        );
        assert_eq!(
            GROUPS.get(&other.id).unwrap().live_bytes.load(Ordering::Relaxed),
            0,
            "the currently-active-but-uninvolved group must not be touched"
        );
    }

    #[tokio::test]
    async fn run_tracked_group_is_gone_once_the_wrapped_future_completes() {
        let _serial = TEST_SERIAL.lock().await;
        let meta = GroupMeta::node("wf_rt2".to_string(), "n_gone".to_string(), "code".to_string());
        assert_eq!(run_tracked(meta, async { 1 + 1 }).await, 2);
        assert!(
            snapshot().iter().flat_map(|r| r.nodes.iter()).all(|n| n.node_id != "n_gone"),
            "TrackedGroup must be dropped (and removed from GROUPS) once run_tracked's future resolves"
        );
    }

    #[test]
    fn tracker_skips_an_allocation_whose_shard_is_locked_instead_of_blocking() {
        let _serial = TEST_SERIAL.blocking_lock();
        let group = TrackedGroup::register(GroupMeta::run("wf_locked".to_string()))
            .expect("registration should not fail");
        let id = group.id.clone();

        let held = GROUPS.get_mut(&id).expect("group is registered");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_id = id.clone();
        let worker = std::thread::spawn(move || {
            Tracker.allocated(0x1000, 8, 8, worker_id.clone());
            Tracker.deallocated(0x1000, 8, 8, worker_id.clone(), worker_id);
            done_tx.send(()).unwrap();
        });
        let finished = done_rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
        drop(held);
        worker.join().unwrap();

        assert!(finished, "tracker hooks must not wait on a locked shard");
        assert_eq!(GROUPS.get(&id).unwrap().live_bytes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn snapshot_merges_concurrent_runs_of_one_workflow_into_one_entry() {
        let _serial = TEST_SERIAL.blocking_lock();
        let first = TrackedGroup::register(GroupMeta::run("wf_merge".to_string())).unwrap();
        let second = TrackedGroup::register(GroupMeta::run("wf_merge".to_string())).unwrap();
        let node = TrackedGroup::register(GroupMeta::node(
            "wf_merge".to_string(), "n1".to_string(), "http".to_string(),
        )).unwrap();
        Tracker.allocated(0x1000, 10, 10, first.id.clone());
        Tracker.allocated(0x2000, 20, 20, second.id.clone());

        let snap = snapshot();
        let runs: Vec<_> = snap.iter().filter(|r| r.workflow_id == "wf_merge").collect();
        assert_eq!(runs.len(), 1, "one entry per workflow id");
        assert_eq!(runs[0].live_bytes, 30);
        assert_eq!(runs[0].nodes.len(), 1);
        drop((node, second, first));
    }

    #[test]
    fn snapshot_lists_runs_in_start_order() {
        let _serial = TEST_SERIAL.blocking_lock();
        let mut early = GroupMeta::run("wf_order_b".to_string());
        early.started_at_ms = 1;
        let mut late = GroupMeta::run("wf_order_a".to_string());
        late.started_at_ms = 2;
        let _late = TrackedGroup::register(late).unwrap();
        let _early = TrackedGroup::register(early).unwrap();

        let ids: Vec<String> = snapshot()
            .into_iter()
            .map(|r| r.workflow_id)
            .filter(|id| id.starts_with("wf_order_"))
            .collect();
        assert_eq!(ids, ["wf_order_b", "wf_order_a"]);
    }
}
