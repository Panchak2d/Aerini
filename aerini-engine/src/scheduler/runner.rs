use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio_util::sync::CancellationToken;

use crate::error::EngineError;
use crate::executor::{CredentialResolver, WorkflowExecutor};
use crate::model::Workflow;
use crate::node::{NodeRegistry, Reloadable};
use crate::cron::next_cron_delay_secs;
use crate::plugin_loader::{NextFireWatch, PluginLoader};
use crate::EventSink;

use super::{ScheduledJobRow, SchedulerDb, SchedulerStatusEvent, TriggerKind};

type Vars = HashMap<String, Value>;

/// Executor settings applied to every scheduled run.
#[derive(Clone)]
pub(super) struct RunOptions {
    pub env_allowlist:            Option<HashSet<String>>,
    pub shell_exec_disabled:      bool,
    pub code_exec_disabled:       bool,
    pub database_exec_disabled:   bool,
    pub caller_is_admin:          bool,
    pub code_sandbox_enabled:     bool,
    pub code_max_memory_mb:       Option<u64>,
    pub parallel_execution:       bool,
    pub max_concurrent_nodes:     usize,
    pub server_max_duration_secs: Option<u64>,
    pub file_sandbox_dir:         Option<PathBuf>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            env_allowlist:            None,
            shell_exec_disabled:      false,
            code_exec_disabled:       false,
            database_exec_disabled:   false,
            caller_is_admin:          false,
            code_sandbox_enabled:     false,
            code_max_memory_mb:       None,
            parallel_execution:       false,
            max_concurrent_nodes:     8,
            server_max_duration_secs: None,
            file_sandbox_dir:         None,
        }
    }
}

impl RunOptions {
    fn apply(&self, executor: WorkflowExecutor) -> WorkflowExecutor {
        let mut executor = executor
            .with_shell_disabled(self.shell_exec_disabled)
            .with_code_disabled(self.code_exec_disabled)
            .with_database_disabled(self.database_exec_disabled)
            .with_caller_is_admin(self.caller_is_admin)
            .with_code_sandbox(self.code_sandbox_enabled)
            .with_code_max_memory_mb(self.code_max_memory_mb)
            .with_parallel_execution(self.parallel_execution)
            .with_max_concurrent_nodes(self.max_concurrent_nodes)
            .with_server_max_duration_secs(self.server_max_duration_secs);
        if let Some(allowlist) = &self.env_allowlist {
            executor = executor.with_env_allowlist(allowlist.iter().cloned().collect());
        }
        if let Some(sandbox) = &self.file_sandbox_dir {
            executor = executor.with_file_sandbox_dir(sandbox.clone());
        }
        executor
    }
}

/// Everything a job task and its runs need, fixed when the job is armed.
pub(super) struct JobContext {
    pub workflow_id:   String,
    pub db:            Arc<dyn SchedulerDb>,
    pub registry:      Arc<Reloadable<NodeRegistry>>,
    pub cred_store:    Arc<dyn CredentialResolver>,
    pub event_sink:    Arc<dyn EventSink>,
    pub options:       RunOptions,
    pub run_semaphore: Arc<Semaphore>,
    pub shutting_down: Arc<AtomicBool>,
    pub active_runs:   Arc<AtomicUsize>,
    pub run_cancels:   Arc<RunCancels>,
}

/// A run's place under the global ceiling and in the count `drain_all` waits on.
struct RunSlot<'a> {
    _permit: SemaphorePermit<'a>,
    _active: ActiveRunGuard<'a>,
}

struct ActiveRunGuard<'a>(&'a AtomicUsize);

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl JobContext {
    fn is_draining(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// Waits for a free slot. `None` once the scheduler is draining.
    async fn admit(&self) -> Option<RunSlot<'_>> {
        let permit = self.run_semaphore.acquire().await.ok()?;
        // Counted before the flag is read, so a drain either waits for this run
        // or this run sees the drain.
        self.active_runs.fetch_add(1, Ordering::SeqCst);
        let slot = RunSlot { _permit: permit, _active: ActiveRunGuard(&self.active_runs) };
        (!self.is_draining()).then_some(slot)
    }

    /// A DB error or a `spawn_blocking` panic reads as "no row".
    async fn row(&self) -> Option<ScheduledJobRow> {
        let db = Arc::clone(&self.db);
        let workflow_id = self.workflow_id.clone();
        tokio::task::spawn_blocking(move || db.scheduler_get(&workflow_id).ok().flatten())
            .await
            .unwrap_or(None)
    }

    /// Runs a status write on the blocking pool. A failure is logged: no caller can act on it.
    async fn write(
        &self,
        what:  &str,
        write: impl FnOnce(&dyn SchedulerDb, &str) -> Result<(), String> + Send + 'static,
    ) {
        let db = Arc::clone(&self.db);
        let workflow_id = self.workflow_id.clone();
        let result = tokio::task::spawn_blocking(move || write(db.as_ref(), &workflow_id))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        warn_on_write_error(result, what, &self.workflow_id);
    }

    async fn record_run(&self, success: bool, error: Option<String>) {
        self.write("run result", move |db, id| db.scheduler_update_run(id, success, error.as_deref(), None)).await;
    }

    async fn set_status(&self, status: &'static str) {
        self.write("job status", move |db, id| db.scheduler_set_status(id, status)).await;
    }

    async fn set_next_run(&self, next: DateTime<Utc>) {
        self.write("next run time", move |db, id| db.scheduler_update_next_run_at(id, &next.to_rfc3339())).await;
    }

    async fn emit_waiting(&self, next_run_at: Option<DateTime<Utc>>) {
        emit_waiting_async(&self.event_sink, &self.db, &self.workflow_id, next_run_at).await;
    }

    async fn emit_error(&self, message: &str) {
        let row = self.row().await;
        emit_status(&self.event_sink, error_event(&self.workflow_id, row.as_ref(), message));
    }

    /// Reports an error that ends the job.
    async fn fail_job(&self, message: &str) {
        self.emit_error(message).await;
        self.set_status("error").await;
    }

    /// Records and reports a run that did not produce a result.
    async fn fail_run(&self, message: &str) {
        self.record_run(false, Some(message.to_string())).await;
        self.emit_error(message).await;
    }

    fn log_skip(&self, reason: &str) {
        self.event_sink.emit("scheduler-skip", serde_json::json!({
            "workflow_id": self.workflow_id,
            "reason": reason
        }));
    }
}

pub(super) fn warn_on_write_error(result: Result<(), String>, what: &str, workflow_id: &str) {
    if let Err(e) = result {
        tracing::warn!(workflow_id = %workflow_id, error = %e, "scheduler: {} not saved", what);
    }
}

/// Cancellation handle of the run currently in flight for each workflow.
/// Cancelling it stops that run only; the job loop and its listener keep going.
#[derive(Default)]
pub(super) struct RunCancels {
    next_id: AtomicU64,
    active:  Mutex<HashMap<String, (u64, CancellationToken)>>,
}

impl RunCancels {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, (u64, CancellationToken)>> {
        self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin(self: &Arc<Self>, workflow_id: &str) -> (CancellationToken, RunCancelGuard) {
        let token = CancellationToken::new();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.lock().insert(workflow_id.to_string(), (id, token.clone()));
        let guard = RunCancelGuard {
            owner:       Arc::clone(self),
            workflow_id: workflow_id.to_string(),
            id,
        };
        (token, guard)
    }

    /// Cancels the run in flight for `workflow_id`. Returns `false` when none is running.
    pub(super) fn cancel(&self, workflow_id: &str) -> bool {
        match self.lock().get(workflow_id) {
            Some((_, token)) => {
                token.cancel();
                true
            }
            None => false,
        }
    }
}

/// Removes a run's entry on drop. Matches on the run's own id so a guard that
/// drops late (an aborted run) cannot remove the entry of a newer run.
struct RunCancelGuard {
    owner:       Arc<RunCancels>,
    workflow_id: String,
    id:          u64,
}

impl Drop for RunCancelGuard {
    fn drop(&mut self) {
        let mut active = self.owner.lock();
        if matches!(active.get(&self.workflow_id), Some((current, _)) if *current == self.id) {
            active.remove(&self.workflow_id);
        }
    }
}

/// Aborts every tracked webhook connection task when dropped, so a hard stop of the job
/// reaches in-flight connections.
#[derive(Default)]
struct AbortOnDropTasks(Vec<tokio::task::JoinHandle<()>>);

impl AbortOnDropTasks {
    fn push(&mut self, handle: tokio::task::JoinHandle<()>) {
        self.0.retain(|h| !h.is_finished());
        self.0.push(handle);
    }

    /// Lets the tracked tasks run on: dropping a `JoinHandle` detaches it.
    fn detach_all(&mut self) {
        self.0.clear();
    }
}

impl Drop for AbortOnDropTasks {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

/// Aborts its task when dropped, so aborting a job task also stops the work it spawned
/// (dropping a bare `JoinHandle` only detaches).
struct AbortOnDropSingle(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDropSingle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Longest single sleep while waiting for a wall-clock time. The Tokio clock stands
/// still while the machine is suspended, so the wall clock is re-read this often.
const WALL_CLOCK_CHECK: Duration = Duration::from_secs(30);

/// Returns once `now()` reaches `target`. With a `period`, also returns after that much
/// awake time, so a clock set backwards cannot stall an interval.
async fn sleep_until_due(
    target: DateTime<Utc>,
    period: Option<Duration>,
    now:    impl Fn() -> DateTime<Utc>,
) {
    let started = tokio::time::Instant::now();
    loop {
        let Ok(mut wait) = (target - now()).to_std() else { return };
        if let Some(period) = period {
            wait = wait.min(period.saturating_sub(started.elapsed()));
        }
        if wait.is_zero() {
            return;
        }
        tokio::time::sleep(wait.min(WALL_CLOCK_CHECK)).await;
    }
}

pub(super) async fn run_job_loop(
    ctx:              Arc<JobContext>,
    trigger:          TriggerKind,
    exec_lock:        Arc<tokio::sync::Mutex<()>>,
    fire_immediately: bool,
    plugin_dir:       Option<Arc<PathBuf>>,
) {
    match trigger {
        TriggerKind::Interval { secs } => {
            run_timed(&ctx, &exec_lock, fire_immediately, |now| {
                let next = super::delta_from_secs(secs)
                    .and_then(|d| now.checked_add_signed(d))
                    .unwrap_or(DateTime::<Utc>::MAX_UTC);
                Ok((next, Some(Duration::from_secs(secs))))
            }).await;
        }
        TriggerKind::Cron { expr } => {
            run_timed(&ctx, &exec_lock, fire_immediately, |now| {
                let delay_secs = next_cron_delay_secs(&expr, &now)?;
                let next = super::delta_from_secs(delay_secs)
                    .and_then(|d| now.checked_add_signed(d))
                    .unwrap_or(DateTime::<Utc>::MAX_UTC);
                Ok((next, None))
            }).await;
        }
        TriggerKind::Once { run_at } => run_once_at(&ctx, run_at).await,
        TriggerKind::Webhook { port, path, method, secret, dedup_window_secs, validate_timestamp } => {
            let route = WebhookRoute { path, method, secret, validate_timestamp };
            run_webhook(ctx, exec_lock, port, route, dedup_window_secs).await;
        }
        TriggerKind::Plugin { type_id, config } => {
            run_plugin(&ctx, &exec_lock, plugin_dir, &type_id, &config).await;
        }
        TriggerKind::Manual => {
            ctx.event_sink.emit("scheduler-error", serde_json::json!({
                "workflow_id": ctx.workflow_id,
                "message": "Manual trigger reached job loop — this is a bug"
            }));
        }
    }
}

/// Interval and Cron jobs. `next_due` returns the next fire time and, for an interval,
/// its period.
async fn run_timed(
    ctx:              &Arc<JobContext>,
    exec_lock:        &tokio::sync::Mutex<()>,
    fire_immediately: bool,
    next_due:         impl Fn(DateTime<Utc>) -> Result<(DateTime<Utc>, Option<Duration>), String>,
) {
    if fire_immediately {
        fire_if_idle(ctx, exec_lock, Vars::new()).await;
    }
    while !ctx.is_draining() {
        let (next, period) = match next_due(Utc::now()) {
            Ok(due) => due,
            Err(e) => {
                ctx.fail_job(&e).await;
                return;
            }
        };
        ctx.set_next_run(next).await;
        ctx.emit_waiting(Some(next)).await;

        sleep_until_due(next, period, Utc::now).await;

        if ctx.is_draining() {
            return;
        }
        fire_if_idle(ctx, exec_lock, Vars::new()).await;
    }
}

async fn run_once_at(ctx: &Arc<JobContext>, run_at: DateTime<Utc>) {
    if run_at > Utc::now() {
        ctx.set_next_run(run_at).await;
        ctx.emit_waiting(Some(run_at)).await;
        sleep_until_due(run_at, None, Utc::now).await;
    } else {
        ctx.event_sink.emit("scheduler-warning", serde_json::json!({
            "workflow_id": ctx.workflow_id,
            "message": format!(
                "Scheduled time ({}) has already passed — running immediately.",
                run_at.format("%Y-%m-%d %H:%M UTC")
            )
        }));
    }
    // A run refused by a drain has not happened, so the job is not done.
    if !fire(ctx, Vars::new()).await {
        return;
    }
    ctx.set_status("done").await;
    let row = ctx.row().await;
    emit_status(&ctx.event_sink, settled_event(&ctx.workflow_id, row.as_ref(), "done"));
}

/// Runs the workflow unless a run of it is already in flight. The returned lock lets the
/// caller publish a follow-up status before the next run can start.
async fn fire_if_idle<'a>(
    ctx:       &Arc<JobContext>,
    exec_lock: &'a tokio::sync::Mutex<()>,
    vars:      Vars,
) -> Option<tokio::sync::MutexGuard<'a, ()>> {
    let Ok(guard) = exec_lock.try_lock() else {
        ctx.log_skip("previous run still in progress");
        return None;
    };
    fire(ctx, vars).await;
    Some(guard)
}

/// Runs the workflow in its own task, so a panic is recorded as a failed run instead of
/// ending the schedule. Returns `false` when a drain refused the run.
async fn fire(ctx: &Arc<JobContext>, vars: Vars) -> bool {
    let Some(_slot) = ctx.admit().await else {
        ctx.log_skip("scheduler is shutting down");
        return false;
    };
    let run_ctx = Arc::clone(ctx);
    let mut run = AbortOnDropSingle(tokio::spawn(async move { execute_run(&run_ctx, vars).await }));
    if let Err(e) = (&mut run.0).await {
        let msg = if e.is_panic() {
            format!("Run panicked: {}", panic_message(e.into_panic()))
        } else {
            format!("Run did not complete: {e}")
        };
        tracing::error!(workflow_id = %ctx.workflow_id, "scheduler: {}", msg);
        ctx.fail_run(&msg).await;
    }
    true
}

async fn load_workflow(ctx: &JobContext) -> Result<Workflow, String> {
    let db = Arc::clone(&ctx.db);
    let workflow_id = ctx.workflow_id.clone();
    let json = tokio::task::spawn_blocking(move || db.load_workflow_json(&workflow_id))
        .await
        .unwrap_or_else(|e| Err(format!("scheduler DB task panicked: {e}")))?
        .ok_or("Workflow deleted from database")?;
    Workflow::from_json(&json).map_err(|e| e.to_string())
}

/// The job's listener already holds a Webhook entry node's port, so that node is handed
/// the request instead of binding again. Matched by node id because the node's stored
/// port and path can differ from the listener's.
fn add_webhook_payload(workflow: &Workflow, vars: &mut Vars) {
    let Some(entry) = super::entry_node(workflow) else { return };
    let var = |key: &str| vars.get(key).cloned().unwrap_or(Value::Null);
    let body = var("body");
    let files = crate::nodes::webhook::files_from_body(&body);
    let mut payload = serde_json::json!({
        "body":    body,
        "headers": var("headers"),
        "method":  var("method"),
        "path":    var("path"),
    });
    if let Some(files) = files {
        payload["files"] = Value::Array(files);
    }
    vars.insert(
        crate::nodes::webhook::WEBHOOK_TRIGGER_PAYLOAD_KEY.to_string(),
        serde_json::json!({ "node_id": entry.id, "payload": payload }),
    );
}

async fn execute_run(ctx: &JobContext, mut vars: Vars) {
    let (cancel_token, _cancel_guard) = ctx.run_cancels.begin(&ctx.workflow_id);
    let row = ctx.row().await;
    emit_status(&ctx.event_sink, status_event(&ctx.workflow_id, row.as_ref(), "running"));

    let workflow = match load_workflow(ctx).await {
        Ok(workflow) => workflow,
        Err(e) => return ctx.fail_run(&e).await,
    };
    add_webhook_payload(&workflow, &mut vars);

    let executor = ctx.options
        .apply(WorkflowExecutor::new(ctx.registry.current(), Arc::clone(&ctx.cred_store)))
        .with_event_sink(Arc::clone(&ctx.event_sink))
        .with_cancel_token(cancel_token);

    let started_at = Utc::now().to_rfc3339();
    match executor.run(Arc::new(workflow), vars).await {
        Ok(result) => {
            ctx.record_run(result.success, result.error.clone()).await;
            let row = ctx.row().await;
            let status = if result.success { "waiting" } else { "error" };
            emit_status(&ctx.event_sink, SchedulerStatusEvent {
                last_run_at: Some(started_at),
                last_error:  if result.success { None } else { result.error.clone() },
                last_result: serde_json::to_value(&result).ok(),
                ..status_event(&ctx.workflow_id, row.as_ref(), status)
            });
        }
        Err(EngineError::ExecutionCancelled) => {
            ctx.record_run(false, Some("Run cancelled by user".to_string())).await;
            ctx.emit_waiting(None).await;
        }
        Err(e) => ctx.fail_run(&e.to_string()).await,
    }
}

/// An event with the fields every status takes from the job row; the rest are unset.
pub(super) fn status_event(
    workflow_id: &str,
    row:         Option<&ScheduledJobRow>,
    status:      &str,
) -> SchedulerStatusEvent {
    SchedulerStatusEvent {
        workflow_id:   workflow_id.to_string(),
        workflow_name: row.map_or_else(|| workflow_id.to_string(), |r| r.workflow_name.clone()),
        status:        status.to_string(),
        run_count:     row.map_or(0, |r| r.run_count),
        last_run_at:   None,
        next_run_at:   None,
        last_error:    None,
        trigger_type:  row.and_then(|r| r.trigger_type()),
        last_result:   None,
    }
}

/// A status between runs, which keeps the outcome of the last one.
fn settled_event(
    workflow_id: &str,
    row:         Option<&ScheduledJobRow>,
    status:      &str,
) -> SchedulerStatusEvent {
    SchedulerStatusEvent {
        last_run_at: row.and_then(|r| r.last_run_at.clone()),
        last_error:  row.and_then(|r| r.last_error.clone()),
        ..status_event(workflow_id, row, status)
    }
}

fn waiting_event(
    workflow_id: &str,
    row:         Option<&ScheduledJobRow>,
    next_run_at: Option<DateTime<Utc>>,
) -> SchedulerStatusEvent {
    SchedulerStatusEvent {
        next_run_at: next_run_at.map(|t| t.to_rfc3339()),
        ..settled_event(workflow_id, row, "waiting")
    }
}

fn error_event(workflow_id: &str, row: Option<&ScheduledJobRow>, message: &str) -> SchedulerStatusEvent {
    SchedulerStatusEvent {
        last_error: Some(message.to_string()),
        ..status_event(workflow_id, row, "error")
    }
}

pub(super) fn emit_status(event_sink: &Arc<dyn EventSink>, event: SchedulerStatusEvent) {
    event_sink.emit("scheduler-status", serde_json::to_value(event).unwrap_or_default());
}

pub(super) fn emit_waiting(
    event_sink:  &Arc<dyn EventSink>,
    db:          &Arc<dyn SchedulerDb>,
    workflow_id: &str,
    next_run_at: Option<DateTime<Utc>>,
) {
    let row = db.scheduler_get(workflow_id).ok().flatten();
    emit_status(event_sink, waiting_event(workflow_id, row.as_ref(), next_run_at));
}

async fn emit_waiting_async(
    event_sink:  &Arc<dyn EventSink>,
    db:          &Arc<dyn SchedulerDb>,
    workflow_id: &str,
    next_run_at: Option<DateTime<Utc>>,
) {
    let db_owned = Arc::clone(db);
    let id = workflow_id.to_string();
    let row = tokio::task::spawn_blocking(move || db_owned.scheduler_get(&id).ok().flatten())
        .await
        .unwrap_or(None);
    emit_status(event_sink, waiting_event(workflow_id, row.as_ref(), next_run_at));
}

pub(super) fn emit_error(
    event_sink:  &Arc<dyn EventSink>,
    db:          &Arc<dyn SchedulerDb>,
    workflow_id: &str,
    message:     &str,
) {
    let row = db.scheduler_get(workflow_id).ok().flatten();
    emit_status(event_sink, error_event(workflow_id, row.as_ref(), message));
}

// ── Webhook trigger ──────────────────────────────────────────────────

/// What a request must match to fire a webhook job.
#[derive(Clone)]
struct WebhookRoute {
    path:               String,
    method:             String,
    secret:             String,
    validate_timestamp: bool,
}

/// Pause after a failed `accept`, so a lasting error such as fd exhaustion cannot spin.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_secs(1);

async fn run_webhook(
    ctx:               Arc<JobContext>,
    exec_lock:         Arc<tokio::sync::Mutex<()>>,
    port:              u16,
    route:             WebhookRoute,
    dedup_window_secs: u64,
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => listener,
        Err(e) => {
            ctx.fail_job(&format!("Failed to bind port {port}: {e}")).await;
            return;
        }
    };
    ctx.emit_waiting(None).await;

    // Request body hash -> when it was last seen. Per job, so workflows never share
    // dedup state and a restart clears it.
    let dedup_seen: Arc<DashMap<[u8; 32], Instant>> = Arc::default();
    let dedup_window = Duration::from_secs(dedup_window_secs);
    // Held by this future, so aborting the job aborts its connections too.
    let mut connections = AbortOnDropTasks::default();
    let mut error_gate = ErrorLogGate::default();

    loop {
        let (mut stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                let msg = format!("Webhook accept error: {e}");
                if error_gate.should_log(&msg, Instant::now()) {
                    ctx.event_sink.emit("scheduler-error", serde_json::json!({
                        "workflow_id": ctx.workflow_id,
                        "message": msg
                    }));
                }
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                continue;
            }
        };

        // A drain lets in-flight runs finish, so their tasks are detached, not aborted.
        if ctx.is_draining() {
            reject(&mut stream, &error_response("503 Service Unavailable")).await;
            connections.detach_all();
            break;
        }

        // One task per connection: a stalled client must not block the accept loop.
        let ctx = Arc::clone(&ctx);
        let exec_lock = Arc::clone(&exec_lock);
        let route = route.clone();
        let dedup_seen = Arc::clone(&dedup_seen);
        connections.push(tokio::spawn(async move {
            let request = tokio::time::timeout(
                Duration::from_secs(10),
                parse_http_request(&mut stream, &route),
            ).await;
            let vars = match request {
                Ok(Ok(vars)) => vars,
                Ok(Err(response)) => return reject(&mut stream, &response).await,
                Err(_) => return reject(&mut stream, &error_response("408 Request Timeout")).await,
            };
            {
                use tokio::io::AsyncWriteExt;
                let ok = format!("HTTP/1.1 200 OK\r\n{CORS_HEADER_LINES}Content-Length: 2\r\n\r\nOK");
                // The run goes ahead even if the caller has stopped listening.
                let _ = stream.write_all(ok.as_bytes()).await;
            }
            if !dedup_window.is_zero() && is_redelivery(&dedup_seen, vars.get("body"), dedup_window) {
                ctx.log_skip("duplicate webhook delivery skipped (dedup window)");
                return;
            }
            if let Some(_guard) = fire_if_idle(&ctx, &exec_lock, vars).await {
                ctx.emit_waiting(None).await;
            }
        }));
    }
}

/// Whether the same body arrived within `window`. Providers that retry resend it byte
/// for byte. Empty bodies are never duplicates: separate pings would all look alike.
fn is_redelivery(
    seen:   &DashMap<[u8; 32], Instant>,
    body:   Option<&Value>,
    window: Duration,
) -> bool {
    let Some(body) = body.filter(|b| b.as_str() != Some("")) else { return false };
    let key = *blake3::hash(body.to_string().as_bytes()).as_bytes();
    let now = Instant::now();
    // `insert` checks and writes under one shard lock, so two identical deliveries
    // cannot both pass.
    let duplicate = seen.insert(key, now).is_some_and(|at| now.duration_since(at) < window);
    if !duplicate {
        seen.retain(|_, at| now.duration_since(*at) < window);
    }
    duplicate
}

// ── Plugin trigger ───────────────────────────────────────────────────

async fn run_plugin(
    ctx:        &Arc<JobContext>,
    exec_lock:  &tokio::sync::Mutex<()>,
    plugin_dir: Option<Arc<PathBuf>>,
    type_id:    &str,
    config:     &str,
) {
    let Some(plugin_dir) = plugin_dir else {
        ctx.fail_job(&format!(
            "Plugin trigger \"{type_id}\": no plugin directory is configured for this scheduler."
        )).await;
        return;
    };
    ctx.emit_waiting(None).await;

    // Each pass starts a fresh plugin instance. A failure to resolve or start it is
    // retried, not fatal: a plugin can be installed after the job is armed.
    let mut backoff = RestartBackoff::default();
    let mut error_gate = ErrorLogGate::default();
    while !ctx.is_draining() {
        let loader = match PluginLoader::shared() {
            Ok(loader) => loader,
            Err(e) => {
                ctx.fail_job(&e).await;
                return;
            }
        };
        let sandbox = ctx.options.file_sandbox_dir.as_deref();
        let (pump, mut events, next_fire) =
            match loader.start_trigger(&plugin_dir, type_id, config, sandbox).await {
                Ok(started) => started,
                Err(e) => {
                    let msg = format!("Plugin trigger \"{type_id}\": {e}");
                    if error_gate.should_log(&msg, Instant::now()) {
                        ctx.emit_error(&msg).await;
                    }
                    tokio::time::sleep(backoff.next_delay()).await;
                    continue;
                }
            };
        let pump = AbortOnDropSingle(pump);
        // Display only: the reported time never decides when a run starts.
        let _next_fire_forwarder = AbortOnDropSingle(tokio::spawn(forward_next_fire(
            next_fire.clone(),
            Arc::clone(ctx),
        )));
        let started = Instant::now();
        let mut delivered_event = false;

        while !ctx.is_draining() {
            match events.recv().await {
                Some(Ok(data)) => {
                    delivered_event = true;
                    if ctx.is_draining() {
                        break;
                    }
                    let run = fire_if_idle(ctx, exec_lock, plugin_event_to_vars(&data)).await;
                    // A finished run's status has no next-fire time; restore it.
                    let reported = *next_fire.borrow();
                    if run.is_some() && reported.is_some() {
                        ctx.emit_waiting(reported).await;
                    }
                }
                // The pump ends right after an error.
                Some(Err(e)) => {
                    let msg = format!("Plugin trigger \"{type_id}\": {e}");
                    if error_gate.should_log(&msg, Instant::now()) {
                        ctx.emit_error(&msg).await;
                    }
                    break;
                }
                None => break,
            }
        }

        drop(pump);
        if ctx.is_draining() {
            return;
        }
        if plugin_run_was_healthy(delivered_event, started.elapsed()) {
            backoff.reset();
        }
        tokio::time::sleep(backoff.next_delay()).await;
    }
}

/// Shortest gap between two next-fire status events, so a guest that reports in a tight
/// loop cannot flood the event stream. Reports inside the gap collapse into the latest.
const NEXT_FIRE_EVENT_MIN_GAP: Duration = Duration::from_secs(1);

async fn forward_next_fire(mut watch: NextFireWatch, ctx: Arc<JobContext>) {
    while watch.changed().await.is_ok() {
        let next = *watch.borrow_and_update();
        ctx.emit_waiting(next).await;
        tokio::time::sleep(NEXT_FIRE_EVENT_MIN_GAP).await;
    }
}

/// First pause before a plugin trigger is restarted; doubles per consecutive failure.
const PLUGIN_RESTART_BACKOFF_INITIAL: Duration = Duration::from_secs(5);
const PLUGIN_RESTART_BACKOFF_MAX: Duration = Duration::from_secs(300);

/// A plugin instance that lasts this long, or delivers an event, resets the pause.
const PLUGIN_RUN_HEALTHY_AFTER: Duration = Duration::from_secs(60);

const ERROR_LOG_INTERVAL: Duration = Duration::from_secs(300);

/// Pause before restart attempt number `failures` (0-based).
fn plugin_restart_delay(failures: u32) -> Duration {
    PLUGIN_RESTART_BACKOFF_INITIAL
        .saturating_mul(1u32 << failures.min(6))
        .min(PLUGIN_RESTART_BACKOFF_MAX)
}

fn plugin_run_was_healthy(delivered_event: bool, lasted: Duration) -> bool {
    delivered_event || lasted >= PLUGIN_RUN_HEALTHY_AFTER
}

#[derive(Default)]
struct RestartBackoff {
    failures: u32,
}

impl RestartBackoff {
    fn next_delay(&mut self) -> Duration {
        let delay = plugin_restart_delay(self.failures);
        self.failures = self.failures.saturating_add(1);
        delay
    }

    fn reset(&mut self) {
        self.failures = 0;
    }
}

/// Suppresses repeats of an identical error message within [`ERROR_LOG_INTERVAL`].
#[derive(Default)]
struct ErrorLogGate {
    last_logged: HashMap<String, Instant>,
}

impl ErrorLogGate {
    fn should_log(&mut self, message: &str, now: Instant) -> bool {
        self.last_logged
            .retain(|_, at| now.saturating_duration_since(*at) < ERROR_LOG_INTERVAL);
        if self.last_logged.contains_key(message) {
            return false;
        }
        self.last_logged.insert(message.to_string(), now);
        true
    }
}

/// A JSON object's keys become the run's vars, matching Webhook's structured payload.
/// Anything else, invalid JSON included, is wrapped under `"data"`.
fn plugin_event_to_vars(data: &str) -> Vars {
    match serde_json::from_str::<Value>(data) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        Ok(other) => Vars::from([("data".to_string(), other)]),
        Err(_) => Vars::from([("data".to_string(), Value::String(data.to_string()))]),
    }
}

// ── Webhook HTTP ─────────────────────────────────────────────────────

/// Reads one line, capped while reading: `read_line` would grow its buffer without
/// bound before any length check. `Ok(None)` means `max_len` bytes held no newline.
async fn read_line_capped(
    reader:  &mut (impl tokio::io::AsyncRead + Unpin),
    max_len: usize,
) -> std::io::Result<Option<String>> {
    use tokio::io::AsyncReadExt;

    let mut buf  = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if buf.len() >= max_len {
            return Ok(None);
        }
        if reader.read(&mut byte).await? == 0 {
            break;
        }
        buf.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Header lines of every webhook response. The origin is a wildcard because the endpoint
/// takes third-party callers (see `with_cors` in `nodes::webhook`). `Connection: close`
/// because one request is read per connection, so a client must not pool it.
const CORS_HEADER_LINES: &str = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, PUT, OPTIONS\r\nAccess-Control-Allow-Headers: content-type, x-webhook-secret, x-webhook-timestamp\r\nConnection: close\r\n";

fn error_response(status: &str) -> String {
    format!("HTTP/1.1 {status}\r\n{CORS_HEADER_LINES}Content-Length: 0\r\n\r\n")
}

/// Cap on request bytes discarded after a refusal: the largest body plus headers.
const MAX_DISCARD_BYTES: u64 = 2_000_000;

/// Sends a final response, then reads off what the client is still sending: closing
/// with unread input resets the connection and can lose the response.
async fn reject(stream: &mut TcpStream, response: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    if stream.write_all(response.as_bytes()).await.is_err() || stream.shutdown().await.is_err() {
        return;
    }
    let mut rest = stream.take(MAX_DISCARD_BYTES);
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        tokio::io::copy(&mut rest, &mut tokio::io::sink()),
    ).await;
}

/// Whether `Origin` names this machine: a loopback page or the desktop webview.
fn is_local_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else { return false };
    matches!(url.scheme(), "http" | "https" | "tauri")
        && url.host_str().is_some_and(|host| {
            matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost")
        })
}

/// Whether a web page from another machine sent the request. A browser puts `Origin` on
/// cross-origin writes and `Sec-Fetch-Site` on requests to loopback; other clients send
/// neither.
fn from_foreign_web_page(headers: &serde_json::Map<String, Value>) -> bool {
    let header = |name: &str| headers.get(name).and_then(Value::as_str);
    match header("origin") {
        Some(origin) => !is_local_origin(origin),
        None => header("sec-fetch-site") == Some("cross-site"),
    }
}

/// Reads one request. `Err` is the complete response to send instead of running.
async fn parse_http_request(stream: &mut TcpStream, route: &WebhookRoute) -> Result<Vars, String> {
    use tokio::io::{AsyncReadExt, BufReader};

    const MAX_LINE_BYTES: usize = 8192;
    const MAX_HEADERS: usize = 100;
    // A longer declared body is refused, never truncated.
    const MAX_BODY_BYTES: usize = 1_000_000;

    let bad_request = || error_response("400 Bad Request");
    let mut reader = BufReader::new(stream);

    let request_line = match read_line_capped(&mut reader, MAX_LINE_BYTES).await {
        Ok(Some(line)) => line,
        _ => return Err(bad_request()),
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");

    // A browser preflight is answered before any check and never fires the job.
    if method == "OPTIONS" {
        return Err(error_response("204 No Content"));
    }
    if route.method != "ANY" && method != route.method {
        return Err(error_response("405 Method Not Allowed"));
    }
    // A query string is ignored unless the configured path carries it.
    let target_path = target.split_once('?').map_or(target, |(path, _)| path);
    if target != route.path && target_path != route.path {
        return Err(error_response("404 Not Found"));
    }

    let mut headers = serde_json::Map::new();
    let mut header_count = 0;
    loop {
        let line = match read_line_capped(&mut reader, MAX_LINE_BYTES).await {
            Ok(Some(line)) if !line.is_empty() => line,
            Ok(None) => return Err(error_response("431 Request Header Fields Too Large")),
            _ => return Err(bad_request()),
        };
        if line.trim().is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return Err(error_response("431 Request Header Fields Too Large"));
        }
        if let Some((name, value)) = line.trim().split_once(':') {
            headers.insert(name.trim().to_lowercase(), Value::String(value.trim().to_string()));
        }
    }

    // The secret is removed so it never reaches the trigger payload or run history.
    let provided_secret = headers.remove("x-webhook-secret");
    if route.secret.is_empty() {
        // Without a secret, any site the user visits could otherwise fire the workflow.
        if from_foreign_web_page(&headers) {
            return Err(error_response("403 Forbidden"));
        }
    } else {
        let provided = provided_secret.as_ref().and_then(Value::as_str).unwrap_or("");
        if !crate::nodes::webhook::credential_valid(&route.secret, &route.path, provided) {
            return Err(error_response("401 Unauthorized"));
        }
    }

    let header = |name: &str| headers.get(name).and_then(Value::as_str);
    if route.validate_timestamp {
        let Some(sent_at) = header("x-webhook-timestamp").and_then(|v| v.parse::<i64>().ok()) else {
            return Err(bad_request());
        };
        if !crate::nodes::webhook::timestamp_within_window(
            crate::nodes::webhook::unix_now(), sent_at, crate::nodes::webhook::TIMESTAMP_WINDOW_SECS,
        ) {
            return Err(error_response("401 Unauthorized"));
        }
    }

    // A chunked body has no Content-Length and is refused rather than dropped.
    let content_length = match header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(n) => n,
        None if matches!(method, "POST" | "PUT" | "PATCH") => {
            return Err(error_response("411 Length Required"));
        }
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err(error_response("413 Payload Too Large"));
    }

    // Grown as bytes arrive, so a declared length alone pins no memory.
    let mut body = Vec::with_capacity(content_length.min(16 * 1024));
    let read = (&mut reader).take(content_length as u64).read_to_end(&mut body).await;
    if read.is_err() || body.len() != content_length {
        return Err(bad_request());
    }
    let body = String::from_utf8_lossy(&body).into_owned();
    let body = serde_json::from_str(&body).unwrap_or(Value::String(body));

    Ok(Vars::from([
        ("body".to_string(), body),
        ("headers".to_string(), Value::Object(headers)),
        ("method".to_string(), Value::String(method.to_string())),
        ("path".to_string(), Value::String(route.path.clone())),
    ]))
}

/// Drives `SchedulerDaemon::start_job` end to end against a real database and listener.
#[cfg(test)]
mod integration_tests {
    use crate::db::WorkflowDb;
    use crate::executor::{CredentialResolveError, CredentialResolver};
    use crate::model::{NodeType, Workflow, WorkflowEdge, WorkflowNode};
    use crate::node::{NodeRegistry, Reloadable};
    use crate::nodes::register_builtins;
    use crate::scheduler::{SchedulerDaemon, SchedulerDb};
    use crate::EventSink;
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct NoopCredentials;
    #[async_trait::async_trait]
    impl CredentialResolver for NoopCredentials {
        async fn resolve(&self, _id: &str) -> Result<crate::executor::SecretString, CredentialResolveError> {
            Err(CredentialResolveError::NotFound)
        }
    }

    #[derive(Clone, Default)]
    struct CapturingSink(Arc<Mutex<Vec<(String, Value)>>>);
    impl EventSink for CapturingSink {
        fn emit(&self, event: &str, payload: Value) {
            self.0.lock().expect("CapturingSink mutex poisoned").push((event.to_string(), payload));
        }
    }

    impl CapturingSink {
        fn statuses(&self, matches: impl Fn(&Value) -> bool) -> Vec<Value> {
            self.0.lock().expect("CapturingSink mutex poisoned").iter()
                .filter(|(name, p)| name == "scheduler-status" && matches(p))
                .map(|(_, p)| p.clone())
                .collect()
        }

        /// The post-run events: only they carry a `last_result`.
        fn runs(&self) -> Vec<Value> {
            self.statuses(|p| !p["last_result"].is_null())
        }
    }

    async fn wait_for(mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..100 {
            if done() { return true; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn run_event(sink: &CapturingSink, index: usize) -> Value {
        assert!(wait_for(|| sink.runs().len() > index).await, "run {index} never finished");
        sink.runs().swap_remove(index)
    }

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A daemon over a fresh database holding one workflow.
    struct Rig {
        daemon: SchedulerDaemon,
        sink:   CapturingSink,
        id:     String,
        _dir:   TempDir,
    }

    impl Rig {
        fn new(tag: &str, workflow: &Workflow, registry: Option<NodeRegistry>) -> Self {
            let dir = std::env::temp_dir().join(format!("aerini_runner_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp data dir failed");
            let db = WorkflowDb::open(&dir.join("scheduler.db"), 4).expect("WorkflowDb::open failed");
            db.save(workflow).expect("save workflow failed");
            let registry = registry.unwrap_or_else(|| {
                let mut registry = NodeRegistry::new();
                register_builtins(&mut registry, &dir, None);
                registry
            });
            let sink = CapturingSink::default();
            let daemon = SchedulerDaemon::new(
                Arc::new(db) as Arc<dyn SchedulerDb>,
                Arc::new(Reloadable::new(registry)),
                Arc::new(NoopCredentials),
                Arc::new(sink.clone()),
            );
            Rig { daemon, sink, id: workflow.id.clone(), _dir: TempDir(dir) }
        }

        fn start(&self) {
            self.daemon.start_job(&self.id, None, Some(false)).expect("start_job failed");
        }
    }

    fn node(id: &str, type_id: &str, config: Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            node_type_id: type_id.to_string(),
            node_type: NodeType::Utility,
            name: id.to_string(),
            config,
            credentials: Default::default(),
            input_schema: json!({}),
            output_schema: json!({}),
            retry: Default::default(),
            fallback_node: None,
            disabled: false,
            position: Default::default(),
        }
    }

    /// A workflow wiring `nodes` into a chain.
    fn chain(id: &str, nodes: Vec<WorkflowNode>) -> Workflow {
        let mut wf = Workflow::new(id, id);
        wf.edges = nodes.windows(2).map(|pair| WorkflowEdge {
            id: format!("{}-{}", pair[0].id, pair[1].id),
            from_node: pair[0].id.clone(),
            from_port: "output".to_string(),
            to_node: pair[1].id.clone(),
            to_port: "input".to_string(),
            condition: None,
            on_success: None,
            on_failure: None,
        }).collect();
        wf.nodes = nodes;
        wf
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn webhook(port: u16, dedup_window_secs: u64) -> WorkflowNode {
        node("trigger", "webhook", json!({
            "port": port, "path": "/hook", "method": "POST", "dedup_window_secs": dedup_window_secs
        }))
    }

    /// Webhook -> JSON extract -> Output. Output names its source so the assertions do
    /// not depend on its fallback order.
    fn echo_workflow(port: u16) -> Workflow {
        chain("wf-echo", vec![
            webhook(port, 0),
            node("extract", "json", json!({ "operation": "extract", "pointer": "/trigger/body" })),
            node("out", "output", json!({ "source_node": "extract" })),
        ])
    }

    /// Sends the request, retrying while the spawned job task is still binding.
    async fn send(method: reqwest::Method, port: u16, body: Option<&Value>) -> reqwest::Response {
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/hook");
        for _ in 0..40 {
            let mut request = client.request(method.clone(), &url);
            if let Some(body) = body {
                request = request.json(body);
            }
            if let Ok(response) = request.send().await {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("webhook listener never accepted a connection");
    }

    async fn post(port: u16, body: &Value) {
        let response = send(reqwest::Method::POST, port, Some(body)).await;
        assert!(response.status().is_success(), "got {}", response.status());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduler_webhook_run_completes_against_real_listener() {
        let port = free_port();
        let rig = Rig::new("echo", &echo_workflow(port), None);
        rig.start();
        post(port, &json!({ "hello": "world" })).await;

        let event = run_event(&rig.sink, 0).await;
        assert_eq!(event["status"], "waiting", "{event:?}");
        let result = &event["last_result"];
        assert_eq!(result["success"], true, "{result:?}");
        let trigger = &result["node_outputs"]["trigger"];
        assert_eq!(trigger["method"], "POST");
        assert_eq!(trigger["path"], "/hook");
        assert_eq!(trigger["body"], json!({ "hello": "world" }));
        assert!(trigger["headers"].is_object());
        assert_eq!(result["node_outputs"]["extract"]["result"], json!({ "hello": "world" }));
        assert_eq!(result["node_outputs"]["out"]["value"], json!({ "result": { "hello": "world" } }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_webhook_body_within_window_runs_workflow_once() {
        let port = free_port();
        let rig = Rig::new("dedup", &chain("wf-dedup", vec![webhook(port, 30)]), None);
        rig.start();
        let body = json!({ "id": "evt_same_delivery_retried" });
        post(port, &body).await;
        post(port, &body).await;

        run_event(&rig.sink, 0).await;
        // Time for a second run to show up if the delivery was not deduplicated.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(rig.sink.runs().len(), 1);
        assert!(rig.sink.0.lock().unwrap().iter().any(|(name, p)| {
            name == "scheduler-skip" && p["reason"] == "duplicate webhook delivery skipped (dedup window)"
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduler_webhook_run_exposes_attachments_as_files() {
        let port = free_port();
        let rig = Rig::new("files", &echo_workflow(port), None);
        rig.start();
        let attachments = json!([{ "filename": "a.png", "data": "AAAA", "mime_type": "image/png" }]);

        post(port, &json!({ "message": "hi", "attachments": attachments })).await;
        let with = run_event(&rig.sink, 0).await["last_result"]["node_outputs"]["trigger"].clone();
        post(port, &json!({ "message": "hi again" })).await;
        let without = run_event(&rig.sink, 1).await["last_result"]["node_outputs"]["trigger"].clone();

        assert_eq!(with["files"], attachments);
        assert_eq!(with["body"]["attachments"], attachments);
        assert!(without.as_object().unwrap().get("files").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduler_webhook_options_preflight_gets_cors_and_does_not_trigger_run() {
        let port = free_port();
        let rig = Rig::new("cors", &echo_workflow(port), None);
        rig.start();

        let preflight = send(reqwest::Method::OPTIONS, port, None).await;
        assert!(preflight.status().is_success(), "got {}", preflight.status());
        assert_eq!(preflight.headers()["access-control-allow-origin"], "*");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rig.sink.runs().is_empty(), "a preflight must not fire the workflow");

        post(port, &json!({ "hello": "world" })).await;
        assert_eq!(run_event(&rig.sink, 0).await["last_result"]["success"], true);
    }

    /// An already-due Once schedule into a SQLite query that needs `allow_raw_sql`,
    /// which only an admin caller unlocks.
    fn raw_sql_workflow(sqlite: &std::path::Path) -> Workflow {
        chain("wf-raw-sql", vec![
            due_schedule(),
            node("db", "database", json!({
                "db_type": "sqlite",
                "db_path": sqlite.to_str().expect("temp path is UTF-8"),
                "operation": "query",
                "query": "SELECT 1 WHERE 'x' = 'x'",
                "allow_raw_sql": true,
            })),
        ])
    }

    fn due_schedule() -> WorkflowNode {
        node("sched", "schedule", json!({
            "mode": "once",
            "run_at": (chrono::Utc::now() - chrono::Duration::seconds(2)).to_rfc3339(),
        }))
    }

    async fn run_raw_sql(tag: &str, is_admin: bool) -> Value {
        let sqlite = std::env::temp_dir().join(format!("aerini_runner_{tag}_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&sqlite);
        let mut rig = Rig::new(tag, &raw_sql_workflow(&sqlite), None);
        rig.daemon = rig.daemon.with_caller_is_admin(is_admin);
        rig.start();
        let result = run_event(&rig.sink, 0).await["last_result"].clone();
        let _ = std::fs::remove_file(&sqlite);
        result
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_run_with_caller_is_admin_unlocks_allow_raw_sql() {
        let result = run_raw_sql("admin", true).await;
        assert_eq!(result["success"], true, "{result:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_run_without_caller_is_admin_still_blocks_allow_raw_sql() {
        let result = run_raw_sql("not_admin", false).await;
        assert_eq!(result["success"], false, "{result:?}");
        let error = result["error"].as_str().unwrap_or_default();
        assert!(error.contains("single-quoted"), "got {error:?}");
    }

    struct PanicNode;
    #[async_trait::async_trait]
    impl crate::node::Node for PanicNode {
        fn type_id(&self) -> &'static str { "test_panic_node" }
        fn display_name(&self) -> &'static str { "Test Panic Node" }
        fn node_type(&self) -> NodeType { NodeType::Action }
        fn version(&self) -> &'static str { "0.0.0" }
        fn input_schema(&self) -> Value { json!({}) }
        fn output_schema(&self) -> Value { json!({}) }
        async fn execute(&self, _input: crate::model::NodeInput) -> crate::model::NodeOutput {
            panic!("simulated node panic");
        }
    }

    fn panic_rig(tag: &str, schedule: WorkflowNode) -> Rig {
        let wf = chain("wf-panic", vec![schedule, node("boom", "test_panic_node", json!({}))]);
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(crate::nodes::schedule::ScheduleNode));
        registry.register(Arc::new(PanicNode));
        Rig::new(tag, &wf, Some(registry))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn panicking_node_reports_visible_error_not_silent_drop() {
        let rig = panic_rig("panic_error", due_schedule());
        rig.start();
        let reports_panic = |p: &Value| {
            p["status"] == "error" && p["last_error"].as_str().unwrap_or("").contains("panicked")
        };
        assert!(wait_for(|| !rig.sink.statuses(reports_panic).is_empty()).await);
        // The job's closing status keeps the failure.
        assert!(wait_for(|| !rig.sink.statuses(|p| p["status"] == "done").is_empty()).await);
        let done = &rig.sink.statuses(|p| p["status"] == "done")[0];
        assert!(done["last_error"].as_str().unwrap_or("").contains("panicked"), "{done:?}");
    }

    /// Takes over 10 s: the shortest interval `extract_trigger` allows.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn panicking_node_does_not_kill_the_scheduling_loop() {
        let rig = panic_rig(
            "panic_loop",
            node("sched", "schedule", json!({ "mode": "interval", "interval_secs": 10 })),
        );
        rig.start();
        let running = || rig.sink.statuses(|p| p["status"] == "running").len();
        for _ in 0..3 {
            if wait_for(|| running() >= 2).await { break; }
        }
        assert!(running() >= 2, "the job must fire again after a panic; got {}", running());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_run_stops_only_the_inflight_run_and_the_listener_keeps_serving() {
        let port = free_port();
        let wf = chain("wf-cancel", vec![
            webhook(port, 0),
            node("slow", "delay", json!({ "duration": 60, "unit": "s" })),
        ]);
        let rig = Rig::new("cancel", &wf, None);
        let status = |s: &'static str| rig.sink.statuses(move |p| p["status"] == s).len();
        assert!(!rig.daemon.cancel_run(&rig.id), "nothing is running yet");
        rig.start();

        post(port, &json!({ "n": 1 })).await;
        assert!(wait_for(|| status("running") >= 1).await, "run never started");
        let waiting_before = status("waiting");
        assert!(rig.daemon.cancel_run(&rig.id));
        assert!(wait_for(|| status("waiting") > waiting_before).await, "cancel must end the run");
        assert_eq!(status("error"), 0, "a user cancel is not an error status");
        assert!(wait_for(|| !rig.daemon.cancel_run(&rig.id)).await, "a finished run is forgotten");

        post(port, &json!({ "n": 2 })).await;
        assert!(wait_for(|| status("running") >= 2).await, "next request must start a run");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_a_job_mid_run_closes_its_running_nodes() {
        let port = free_port();
        let wf = chain("wf-stop", vec![
            webhook(port, 0),
            node("slow", "delay", json!({ "duration": 60, "unit": "s" })),
        ]);
        let rig = Rig::new("stop", &wf, None);
        rig.start();
        post(port, &json!({ "n": 1 })).await;
        let slow_status = || {
            rig.sink.0.lock().unwrap().iter()
                .rfind(|(name, p)| name == "node-status" && p["node_id"] == "slow")
                .map(|(_, p)| p["status"].clone())
        };
        assert!(wait_for(|| slow_status() == Some(json!("running"))).await);
        rig.daemon.stop_job(&rig.id).unwrap();
        assert!(wait_for(|| slow_status() == Some(json!("error"))).await, "{:?}", slow_status());
    }
}

#[cfg(test)]
mod job_context_tests {
    use super::*;

    struct NoDb;
    impl SchedulerDb for NoDb {
        fn scheduler_list_active(&self) -> Result<Vec<ScheduledJobRow>, String> { Ok(vec![]) }
        fn scheduler_list_all(&self) -> Result<Vec<ScheduledJobRow>, String> { Ok(vec![]) }
        fn scheduler_upsert(&self, _row: &ScheduledJobRow) -> Result<(), String> { Ok(()) }
        fn scheduler_update_run(&self, _: &str, _: bool, _: Option<&str>, _: Option<&str>) -> Result<(), String> { Ok(()) }
        fn scheduler_set_status(&self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_clear_next_run(&self, _: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_update_next_run_at(&self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_get(&self, _: &str) -> Result<Option<ScheduledJobRow>, String> { Ok(None) }
        fn load_workflow_json(&self, _: &str) -> Result<Option<String>, String> { Ok(None) }
    }

    struct NoCreds;
    #[async_trait::async_trait]
    impl CredentialResolver for NoCreds {
        async fn resolve(&self, _: &str) -> Result<crate::executor::SecretString, crate::executor::CredentialResolveError> {
            Err(crate::executor::CredentialResolveError::NotFound)
        }
    }

    struct NullSink;
    impl EventSink for NullSink {
        fn emit(&self, _: &str, _: Value) {}
    }

    #[tokio::test]
    async fn a_drain_refuses_new_runs_and_counts_only_admitted_ones() {
        let ctx = JobContext {
            workflow_id:   "wf".to_string(),
            db:            Arc::new(NoDb),
            registry:      Arc::new(Reloadable::new(NodeRegistry::new())),
            cred_store:    Arc::new(NoCreds),
            event_sink:    Arc::new(NullSink),
            options:       RunOptions::default(),
            run_semaphore: Arc::new(Semaphore::new(1)),
            shutting_down: Arc::default(),
            active_runs:   Arc::default(),
            run_cancels:   Arc::default(),
        };
        let slot = ctx.admit().await;
        assert!(slot.is_some());
        assert_eq!(ctx.active_runs.load(Ordering::SeqCst), 1);
        drop(slot);
        ctx.shutting_down.store(true, Ordering::SeqCst);
        assert!(ctx.admit().await.is_none());
        assert_eq!(ctx.active_runs.load(Ordering::SeqCst), 0);
        assert_eq!(ctx.run_semaphore.available_permits(), 1);
    }

    #[test]
    fn a_waiting_status_keeps_the_last_runs_error() {
        let row = ScheduledJobRow {
            workflow_id:   "wf".to_string(),
            workflow_name: "Name".to_string(),
            trigger_kind:  String::new(),
            status:        "active".to_string(),
            always_on:     false,
            run_count:     2,
            last_run_at:   Some("2026-01-02T00:00:00Z".to_string()),
            next_run_at:   None,
            last_error:    Some("boom".to_string()),
            created_at:    "2026-01-01T00:00:00Z".to_string(),
        };
        let event = waiting_event("wf", Some(&row), None);
        assert_eq!((event.status.as_str(), event.last_error.as_deref()), ("waiting", Some("boom")));
        assert_eq!((event.workflow_name.as_str(), event.run_count), ("Name", 2));
    }
}

#[cfg(test)]
mod wall_clock_tests {
    use super::*;

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_wall_clock_jump_past_the_target_ends_the_wait() {
        let started = tokio::time::Instant::now();
        // The machine sleeps two hours, unseen by the Tokio clock, during the first chunk.
        let now = move || {
            let awake = started.elapsed().as_secs() as i64;
            at(if awake == 0 { 0 } else { awake + 7_200 })
        };
        sleep_until_due(at(3_600), None, now).await;
        assert_eq!(started.elapsed(), WALL_CLOCK_CHECK);
    }

    #[tokio::test(start_paused = true)]
    async fn a_clock_set_backwards_does_not_stall_an_interval() {
        let started = tokio::time::Instant::now();
        sleep_until_due(at(70), Some(Duration::from_secs(70)), || at(-86_400)).await;
        assert_eq!(started.elapsed(), Duration::from_secs(70));
    }
}

#[cfg(test)]
mod run_cancels_tests {
    use super::*;

    #[test]
    fn cancel_reaches_only_the_named_workflow_and_a_finished_run_is_forgotten() {
        let cancels = Arc::new(RunCancels::default());
        let (token_a, guard_a) = cancels.begin("wf_a");
        let (token_b, _guard_b) = cancels.begin("wf_b");

        assert!(cancels.cancel("wf_a"));
        assert!(token_a.is_cancelled());
        assert!(!token_b.is_cancelled());

        drop(guard_a);
        assert!(!cancels.cancel("wf_a"), "a finished run has no entry left to cancel");
        assert!(!cancels.cancel("never_started"));
    }

    #[test]
    fn a_late_dropping_guard_does_not_remove_a_newer_runs_entry() {
        let cancels = Arc::new(RunCancels::default());
        let (_old_token, old_guard) = cancels.begin("wf");
        let (new_token, _new_guard) = cancels.begin("wf");

        drop(old_guard);

        assert!(cancels.cancel("wf"));
        assert!(new_token.is_cancelled());
    }
}

#[cfg(test)]
mod restart_backoff_tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn restart_delay_doubles_from_five_seconds_to_a_five_minute_cap() {
        let got: Vec<Duration> = (0..9).map(plugin_restart_delay).collect();
        let want: Vec<Duration> = [5, 10, 20, 40, 80, 160, 300, 300, 300].into_iter().map(secs).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn restart_delay_does_not_overflow_for_huge_failure_counts() {
        assert_eq!(plugin_restart_delay(u32::MAX), secs(300));
    }

    #[test]
    fn backoff_resets_to_the_initial_delay() {
        let mut b = RestartBackoff::default();
        assert_eq!((b.next_delay(), b.next_delay(), b.next_delay()), (secs(5), secs(10), secs(20)));
        b.reset();
        assert_eq!(b.next_delay(), secs(5));
    }

    #[test]
    fn run_is_healthy_after_an_event_or_sixty_seconds() {
        assert!(plugin_run_was_healthy(true, secs(1)));
        assert!(plugin_run_was_healthy(false, secs(60)));
        assert!(!plugin_run_was_healthy(false, secs(59)));
    }

    #[test]
    fn identical_error_is_logged_once_per_five_minutes() {
        let t0 = Instant::now();
        let mut gate = ErrorLogGate::default();
        assert!(gate.should_log("boom", t0));
        assert!(!gate.should_log("boom", t0 + secs(299)));
        assert!(gate.should_log("other", t0 + secs(299)));
        assert!(gate.should_log("boom", t0 + secs(300)));
    }
}

#[cfg(test)]
mod request_parsing_tests {
    use super::{parse_http_request, reject, Vars, WebhookRoute};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// What the caller reads back after a refusal, or the parsed vars.
    async fn exchange(raw: String, secret: &str, validate_timestamp: bool) -> Result<Vars, String> {
        let route = WebhookRoute {
            path: "/hook".to_string(),
            method: "POST".to_string(),
            secret: secret.to_string(),
            validate_timestamp,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(raw.as_bytes()).await.unwrap();
            c.shutdown().await.unwrap();
            let mut reply = String::new();
            c.read_to_string(&mut reply).await.map(|_| reply)
        });
        let (mut server, _) = listener.accept().await.unwrap();
        match parse_http_request(&mut server, &route).await {
            Ok(vars) => Ok(vars),
            Err(response) => {
                reject(&mut server, &response).await;
                drop(server);
                Err(client.await.unwrap().expect("the refusal must reach the caller"))
            }
        }
    }

    fn post(target: &str, headers: &str) -> String {
        format!("POST {target} HTTP/1.1\r\n{headers}Content-Length: 2\r\n\r\n{{}}")
    }

    async fn refusal(raw: String, secret: &str, status: &str) {
        let reply = exchange(raw, secret, false).await.unwrap_err();
        assert!(reply.starts_with(&format!("HTTP/1.1 {status}")), "got: {reply}");
    }

    #[tokio::test]
    async fn the_secret_is_checked_and_kept_out_of_the_headers() {
        let vars = exchange(post("/hook", "X-Webhook-Secret:s3\r\n"), "s3", false).await.unwrap();
        assert_eq!(vars["body"], json!({}));
        assert_eq!(vars["headers"], json!({ "content-length": "2" }));
        refusal(post("/hook", "X-Webhook-Secret: nope\r\n"), "s3", "401").await;
    }

    #[tokio::test]
    async fn signed_token_for_the_listener_path_is_accepted_and_a_wrong_path_token_is_not() {
        let token = |path| crate::nodes::webhook::mint_signed_token("s3", path, 60);
        let good = format!("X-Webhook-Secret: {}\r\n", token("/hook"));
        assert!(exchange(post("/hook", &good), "s3", false).await.is_ok());
        let wrong = format!("X-Webhook-Secret: {}\r\n", token("/elsewhere"));
        refusal(post("/hook", &wrong), "s3", "401").await;
    }

    #[tokio::test]
    async fn a_query_string_is_ignored_when_matching_the_path() {
        let vars = exchange(post("/hook?x=1", ""), "", false).await.unwrap();
        assert_eq!(vars["path"], json!("/hook"));
        refusal(post("/other?x=1", ""), "", "404").await;
    }

    #[tokio::test]
    async fn a_refusal_reaches_a_caller_that_is_still_sending() {
        let body = "x".repeat(500_000);
        let raw = format!("POST /other HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        refusal(raw, "", "404").await;
    }

    #[tokio::test]
    async fn headers_beyond_the_limits_are_refused_instead_of_cut_off() {
        // `post` adds Content-Length, the hundredth and hundred-and-first header.
        assert!(exchange(post("/hook", &"X-A: 1\r\n".repeat(99)), "", false).await.is_ok());
        refusal(post("/hook", &"X-A: 1\r\n".repeat(100)), "", "431").await;
        refusal(post("/hook", &format!("X-A: {}\r\n", "a".repeat(9000))), "", "431").await;
        refusal("POST /hook HTTP/1.1\r\nContent-Length: 0\r\n".to_string(), "", "400").await;
    }

    #[tokio::test]
    async fn without_a_secret_only_local_pages_and_non_browser_clients_may_post() {
        for allowed in [
            "",
            "Origin: tauri://localhost\r\n",
            "Origin: http://tauri.localhost\r\n",
            "Origin: http://127.0.0.1:1420\r\n",
            "Origin: http://[::1]:80\r\n",
            "Sec-Fetch-Site: none\r\n",
        ] {
            let got = exchange(post("/hook", allowed), "", false).await;
            assert!(got.is_ok(), "{allowed:?}: {got:?}");
        }
        for foreign in [
            "Origin: https://evil.example\r\n",
            "Origin: http://localhost.evil.example\r\n",
            "Origin: null\r\n",
            "Sec-Fetch-Site: cross-site\r\n",
        ] {
            refusal(post("/hook", foreign), "", "403").await;
        }
        let headers = "Origin: https://evil.example\r\nX-Webhook-Secret: s3\r\n";
        assert!(exchange(post("/hook", headers), "s3", false).await.is_ok());
    }

    #[tokio::test]
    async fn timestamp_header_is_required_and_bounded_only_when_validation_is_on() {
        let now = crate::nodes::webhook::unix_now();
        let with_ts = |ts: i64| post("/hook", &format!("X-Webhook-Timestamp: {ts}\r\n"));

        let reply = exchange(post("/hook", ""), "", true).await.unwrap_err();
        assert!(reply.starts_with("HTTP/1.1 400"), "got: {reply}");
        let reply = exchange(with_ts(now - 3600), "", true).await.unwrap_err();
        assert!(reply.starts_with("HTTP/1.1 401"), "got: {reply}");
        assert!(exchange(with_ts(now), "", true).await.is_ok());
        assert!(exchange(post("/hook", ""), "", false).await.is_ok());
    }

    #[tokio::test]
    async fn body_shorter_than_declared_length_is_a_bad_request() {
        refusal("POST /hook HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc".to_string(), "", "400").await;
    }
}
