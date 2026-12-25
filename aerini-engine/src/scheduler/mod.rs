//! Background scheduler daemon.
//!
//! [`SchedulerDaemon`] manages a map of active jobs. Each job runs in its own `tokio::spawn`
//! task. The daemon is started once at app launch and persists for the application lifetime.
//!
//! # Trigger kinds
//!
//! | Kind | Behaviour |
//! |------|-----------|
//! | `Interval` | Sleep N seconds, run, repeat |
//! | `Cron` | Parse expression, sleep until next boundary, run, repeat |
//! | `Once` | Sleep until target UTC time, run once, mark done |
//! | `Webhook` | Bind TCP port, wait for an HTTP request, check its secret, run, re-arm |
//! | `Plugin` | Run once per event from a trigger plugin |
//! | `Manual` | Not schedulable; `start_job` returns `NotSchedulable` |
//!
//! # `SchedulerDb` trait
//!
//! The daemon persists job state through [`SchedulerDb`]: `WorkflowDb` (SQLite) in the
//! desktop app, `MemSchedulerDb` (in-memory) in `aerini-server` single-workflow mode.

pub mod job;
mod runner;

pub use job::{ScheduledJobRow, SchedulerError, SchedulerStatusEvent, TriggerKind};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::executor::CredentialResolver;
use crate::model::{Workflow, WorkflowNode};
use crate::node::{NodeRegistry, Reloadable};
use crate::cron::next_cron_delay_secs;
use crate::EventSink;

use job::PortConflict;

type JobMap = Arc<Mutex<HashMap<String, JoinHandle<()>>>>;
type PortMap = Arc<Mutex<HashMap<u16, String>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub trait SchedulerDb: Send + Sync + 'static {
    fn scheduler_list_active(&self) -> Result<Vec<ScheduledJobRow>, String>;
    fn scheduler_list_all(&self) -> Result<Vec<ScheduledJobRow>, String>;
    /// Paginated list. Returns (items, total_count).
    /// Override for SQL-backed implementations; default falls back to list_all + Rust-side slice.
    fn scheduler_list_paginated(&self, offset: usize, limit: usize) -> Result<(Vec<ScheduledJobRow>, usize), String> {
        let all = self.scheduler_list_all()?;
        let total = all.len();
        let items = all.into_iter().skip(offset).take(limit).collect();
        Ok((items, total))
    }
    fn scheduler_upsert(&self, row: &ScheduledJobRow) -> Result<(), String>;
    fn scheduler_update_run(
        &self,
        workflow_id: &str,
        success:     bool,
        error_msg:   Option<&str>,
        next_run_at: Option<&str>,
    ) -> Result<(), String>;
    fn scheduler_set_status(&self, workflow_id: &str, status: &str) -> Result<(), String>;
    fn scheduler_clear_next_run(&self, workflow_id: &str) -> Result<(), String>;
    fn scheduler_update_next_run_at(&self, workflow_id: &str, next_run_at: &str) -> Result<(), String>;
    fn scheduler_get(&self, workflow_id: &str) -> Result<Option<ScheduledJobRow>, String>;
    fn load_workflow_json(&self, workflow_id: &str) -> Result<Option<String>, String>;
}

pub struct SchedulerDaemon {
    db:            Arc<dyn SchedulerDb>,
    /// Snapshot is taken at the start of each fire, so a plugin reload reaches the next
    /// fire without re-arming; a fire in progress keeps the one it started with.
    registry:      Arc<Reloadable<NodeRegistry>>,
    cred_store:    Arc<dyn CredentialResolver>,
    event_sink:    Arc<dyn EventSink>,
    jobs:          JobMap,
    webhook_ports: PortMap,
    /// Serialises arming and stopping, so one workflow never gets two job loops and a
    /// stop cannot slip between a start's status write and its job insert.
    lifecycle:     Mutex<()>,
    exec_locks:    Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    env_allowlist:      Option<Arc<std::collections::HashSet<String>>>,
    shell_exec_disabled: bool,
    code_exec_disabled:  bool,
    database_exec_disabled: bool,
    /// Unlocks admin-gated node options (e.g. `allow_raw_sql`). True only for a
    /// single-tenant host; see `WorkflowExecutor::with_caller_is_admin`.
    caller_is_admin: bool,
    code_sandbox_enabled: bool,
    code_max_memory_mb:   Option<u64>,
    parallel_execution:   bool,
    max_concurrent_nodes: usize,
    run_semaphore:        Arc<Semaphore>,
    server_max_duration_secs: Option<u64>,
    file_sandbox_dir: Option<Arc<std::path::PathBuf>>,
    /// Directory `TriggerKind::Plugin` jobs resolve `type_id` against, via
    /// `PluginLoader::shared().start_trigger`. `None` (the default) means no
    /// plugin directory is configured for this scheduler — a `Plugin`
    /// trigger armed under that condition fails immediately with a clear
    /// error rather than the job silently never producing events.
    plugin_dir: std::sync::RwLock<Option<Arc<std::path::PathBuf>>>,
    /// Set to `true` by `drain_all` to prevent new iterations from starting.
    shutting_down: Arc<AtomicBool>,
    /// In-flight `executor.run()` count. Decremented on drop via `ActiveRunGuard`.
    active_runs: Arc<AtomicUsize>,
    run_cancels: Arc<runner::RunCancels>,
}

impl SchedulerDaemon {
    pub fn new(
        db:         Arc<dyn SchedulerDb>,
        registry:   Arc<Reloadable<NodeRegistry>>,
        cred_store: Arc<dyn CredentialResolver>,
        event_sink: Arc<dyn EventSink>,
    ) -> Self {
        const DEFAULT_MAX_CONCURRENT_RUNS: usize = 16;
        Self {
            db,
            registry,
            cred_store,
            event_sink,
            jobs:          Arc::new(Mutex::new(HashMap::new())),
            webhook_ports: Arc::new(Mutex::new(HashMap::new())),
            lifecycle:     Mutex::new(()),
            exec_locks:    Arc::new(Mutex::new(HashMap::new())),
            env_allowlist: None,
            shell_exec_disabled: false,
            code_exec_disabled:  false,
            database_exec_disabled: false,
            caller_is_admin:     false,
            code_sandbox_enabled: false,
            code_max_memory_mb:   None,
            parallel_execution:   false,
            max_concurrent_nodes: 8,
            run_semaphore:        Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_RUNS)),
            server_max_duration_secs: None,
            file_sandbox_dir: None,
            plugin_dir: std::sync::RwLock::new(None),
            shutting_down: Arc::new(AtomicBool::new(false)),
            active_runs:   Arc::new(AtomicUsize::new(0)),
            run_cancels:   Arc::new(runner::RunCancels::default()),
        }
    }

    /// Restrict `{{$env.VAR}}` expressions to the listed variable names.
    pub fn with_env_allowlist(mut self, vars: Vec<String>) -> Self {
        self.env_allowlist = Some(Arc::new(vars.into_iter().collect()));
        self
    }

    /// Disable Shell Command nodes for all workflows run by this scheduler.
    pub fn with_shell_disabled(mut self, disabled: bool) -> Self {
        self.shell_exec_disabled = disabled;
        self
    }

    /// Disable Code (JS) nodes for all workflows run by this scheduler.
    pub fn with_code_disabled(mut self, disabled: bool) -> Self {
        self.code_exec_disabled = disabled;
        self
    }

    /// Disable Database nodes for all workflows run by this scheduler.
    /// Recommended for multi-tenant API deployments to reduce the SSRF surface.
    pub fn with_database_disabled(mut self, disabled: bool) -> Self {
        self.database_exec_disabled = disabled;
        self
    }

    /// Grant admin-level node permissions to every run. Only for a single-tenant host.
    /// Default: `false`.
    pub fn with_caller_is_admin(mut self, is_admin: bool) -> Self {
        self.caller_is_admin = is_admin;
        self
    }

    /// Set the memory cap (MB) for Code (JS) node subprocesses.
    /// Only effective on Linux with sandbox enabled; no-op on macOS/Windows.
    pub fn with_code_max_memory_mb(mut self, mb: Option<u64>) -> Self {
        self.code_max_memory_mb = mb;
        self
    }

    /// Enable Code (JS) node sandboxing for all workflows run by this scheduler.
    pub fn with_code_sandbox(mut self, enabled: bool) -> Self {
        self.code_sandbox_enabled = enabled;
        self
    }

    /// Enable parallel execution of independent branches for all workflows run by
    /// this scheduler. Mirrors `WorkflowExecutor::with_parallel_execution`. Default: false.
    pub fn with_parallel_execution(mut self, enabled: bool) -> Self {
        self.parallel_execution = enabled;
        self
    }

    /// Maximum simultaneous node tasks in parallel mode. Default: 8.
    pub fn with_max_concurrent_nodes(mut self, limit: usize) -> Self {
        self.max_concurrent_nodes = limit.max(1);
        self
    }

    /// Maximum simultaneous workflow runs across all jobs. Default: 16.
    /// When the ceiling is reached, new run attempts queue (await) rather than fail.
    pub fn with_max_concurrent_runs(mut self, limit: usize) -> Self {
        // `Semaphore::new` panics above `MAX_PERMITS`.
        let limit = limit.clamp(1, Semaphore::MAX_PERMITS);
        self.run_semaphore = Arc::new(Semaphore::new(limit));
        self
    }

    /// Set a server-level ceiling on workflow execution time for all jobs run by this scheduler.
    /// Passed through to `WorkflowExecutor::with_server_max_duration_secs`; values are clamped
    /// to 10..=86400 seconds, the same range the executor applies.
    pub fn with_server_max_duration_secs(mut self, secs: Option<u64>) -> Self {
        self.server_max_duration_secs = secs.map(|s| s.clamp(10, 86400));
        self
    }

    /// Restrict File nodes to paths within `dir` for all workflows run by this scheduler.
    pub fn with_file_sandbox_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.file_sandbox_dir = Some(Arc::new(dir));
        self
    }

    /// Set the directory `TriggerKind::Plugin` jobs resolve their `type_id`
    /// against. Not required for any other trigger kind.
    pub fn with_plugin_dir(self, dir: std::path::PathBuf) -> Self {
        self.set_plugin_dir(Some(dir));
        self
    }

    /// Changes the plugin directory for jobs started from now on. A job that
    /// is already running keeps the directory it started with until it is
    /// restarted. `None` clears it.
    pub fn set_plugin_dir(&self, dir: Option<std::path::PathBuf>) {
        let mut guard = self.plugin_dir.write().unwrap_or_else(|e| e.into_inner());
        *guard = dir.map(Arc::new);
    }

    /// Called once at startup. Re-arms all always_on jobs from the DB.
    /// `rt` must be a handle to an active Tokio runtime; it is used to spawn
    /// background tasks so that this method can be called from a sync context
    /// (e.g. Tauri's setup closure) without requiring the calling thread to
    /// have entered the runtime.
    pub fn start(&self, rt: &tokio::runtime::Handle) {
        // Load all rows — not just active — so always_on jobs that were
        // explicitly stopped before the app closed are also re-armed.
        let rows = match self.db.scheduler_list_all() {
            Ok(r)  => r,
            Err(e) => { eprintln!("[scheduler] startup: failed to load jobs — {}", e); return; }
        };

        for row in rows {
            if row.always_on {
                // always_on = start on every app open, regardless of prior status.
                if row.status != "active" {
                    if let Err(e) = self.db.scheduler_set_status(&row.workflow_id, "active") {
                        self.event_sink.emit("scheduler-error", serde_json::json!({
                            "workflow_id": row.workflow_id,
                            "message": format!("Startup: failed to reset always-on job to active: {}", e)
                        }));
                        continue;
                    }
                }
                let fresh_next = self.compute_fresh_next_run(&row);
                if let Some(next) = fresh_next {
                    runner::update_next_run(&self.db, &row.workflow_id, &next);
                }
                let armed = {
                    let _lifecycle = lock(&self.lifecycle);
                    if lock(&self.jobs).contains_key(&row.workflow_id) {
                        Ok(())
                    } else {
                        self.arm_job_internal(&row.workflow_id, None, false, rt)
                    }
                };
                if let Err(e) = armed {
                    runner::emit_error(&self.event_sink, &self.db, &row.workflow_id,
                               &format!("Failed to re-arm on startup: {:?}", e));
                }
            } else if row.status == "active" {
                // Non-always-on job was active when app last shut down.
                // No loop will re-arm it — mark stopped so the frontend is consistent.
                if let Err(e) = self.db.scheduler_set_status(&row.workflow_id, "stopped") {
                    self.event_sink.emit("scheduler-error", serde_json::json!({
                        "workflow_id": row.workflow_id,
                        "message": format!("Failed to mark stale job stopped: {}", e)
                    }));
                } else {
                    self.db.scheduler_clear_next_run(&row.workflow_id).ok();
                    self.emit_stopped(&row.workflow_id, Some(&row));
                }
            }
        }
    }

    pub fn start_job(
        &self,
        workflow_id:   &str,
        port_override: Option<u16>,
        always_on:     Option<bool>,
    ) -> Result<(), SchedulerError> {
        let _lifecycle = lock(&self.lifecycle);
        if lock(&self.jobs).contains_key(workflow_id) {
            return Err(SchedulerError::AlreadyRunning);
        }

        let json = self.db.load_workflow_json(workflow_id)
            .map_err(|e| SchedulerError::Other { message: e })?
            .ok_or(SchedulerError::WorkflowNotFound)?;

        let workflow = Workflow::from_json(&json)
            .map_err(|e| SchedulerError::Other { message: e.to_string() })?;

        let trigger = extract_trigger(&workflow)
            .map_err(|e| SchedulerError::Other { message: e })?;

        if !trigger.is_schedulable() {
            return Err(SchedulerError::NotSchedulable);
        }

        // The job loop fires once before it first parses the expression.
        if let TriggerKind::Cron { expr } = &trigger {
            next_cron_delay_secs(expr, &Utc::now())
                .map_err(|e| SchedulerError::Other { message: e })?;
        }

        let trigger = match trigger {
            TriggerKind::Webhook { port, path, method, secret, dedup_window_secs, validate_timestamp } => {
                let effective_port = port_override.unwrap_or(port);
                check_webhook_port(&*self.db, &self.webhook_ports, workflow_id, effective_port)?;
                probe_port_is_free(effective_port)?;
                TriggerKind::Webhook { port: effective_port, path, method, secret, dedup_window_secs, validate_timestamp }
            }
            other => other,
        };

        let existing = self.db.scheduler_get(workflow_id)
            .map_err(|e| SchedulerError::Other { message: e })?;

        let row = ScheduledJobRow {
            workflow_id:   workflow_id.to_string(),
            workflow_name: workflow.name.clone(),
            trigger_kind:  serde_json::to_string(&trigger).unwrap_or_default(),
            status:        "active".to_string(),
            // `None` keeps the stored flag.
            always_on:     always_on.unwrap_or_else(|| existing.as_ref().is_some_and(|r| r.always_on)),
            run_count:     existing.as_ref().map_or(0, |r| r.run_count),
            last_run_at:   existing.as_ref().and_then(|r| r.last_run_at.clone()),
            next_run_at:   None,
            last_error:    None,
            created_at:    existing.map_or_else(|| Utc::now().to_rfc3339(), |r| r.created_at),
        };
        self.db.scheduler_upsert(&row)
            .map_err(|e| SchedulerError::Other { message: e })?;

        let armed = self.arm_job_internal(workflow_id, Some(trigger), true, &tokio::runtime::Handle::current());
        if armed.is_err() {
            // The port can be taken between the check above and the claim.
            let _ = self.db.scheduler_set_status(workflow_id, "stopped");
        }
        armed
    }

    pub fn stop_job(&self, workflow_id: &str) -> Result<(), String> {
        let row = {
            let _lifecycle = lock(&self.lifecycle);
            let handle = lock(&self.jobs).remove(workflow_id);
            if let Some(handle) = handle {
                handle.abort();
            }
            lock(&self.webhook_ports).retain(|_, v| v != workflow_id);
            self.db.scheduler_set_status(workflow_id, "stopped")?;
            self.db.scheduler_clear_next_run(workflow_id).ok();
            self.db.scheduler_get(workflow_id).ok().flatten()
        };
        self.emit_stopped(workflow_id, row.as_ref());
        Ok(())
    }

    /// Cancels only the run in flight for `workflow_id`. The job, its listener and
    /// its port stay up. Returns `false` when no run is in flight, so calling it
    /// after a run has just finished is harmless.
    pub fn cancel_run(&self, workflow_id: &str) -> bool {
        self.run_cancels.cancel(workflow_id)
    }

    pub fn list_jobs(&self) -> Result<Vec<ScheduledJobRow>, String> {
        self.db.scheduler_list_all()
    }

    pub fn get_job(&self, workflow_id: &str) -> Result<Option<ScheduledJobRow>, String> {
        self.db.scheduler_get(workflow_id)
    }

    pub fn list_jobs_paginated(&self, offset: usize, limit: usize) -> Result<(Vec<ScheduledJobRow>, usize), String> {
        self.db.scheduler_list_paginated(offset, limit)
    }

    pub fn stop_all(&self) {
        let _lifecycle = lock(&self.lifecycle);
        let jobs: Vec<_> = lock(&self.jobs).drain().collect();
        lock(&self.webhook_ports).clear();
        for (wf_id, handle) in jobs {
            handle.abort();
            let _ = self.db.scheduler_set_status(&wf_id, "stopped");
            let _ = self.db.scheduler_clear_next_run(&wf_id);
        }
    }

    pub fn set_always_on(&self, workflow_id: &str, always_on: bool) -> Result<(), String> {
        let mut row = self.db.scheduler_get(workflow_id)?
            .ok_or_else(|| format!("Workflow '{}' not in scheduler", workflow_id))?;
        row.always_on = always_on;
        self.db.scheduler_upsert(&row)?;
        Ok(())
    }

    /// Re-emits `scheduler-status` for every active job, then `scheduler-ready`. Hosts
    /// call it once their `scheduler-status` listener is registered.
    pub fn replay_state(&self) {
        let rows = match self.db.scheduler_list_active() {
            Ok(r)  => r,
            Err(e) => { eprintln!("[scheduler] replay_state: {}", e); return; }
        };
        let job_count = rows.len();
        for row in &rows {
            let next_run: Option<DateTime<Utc>> = row.next_run_at.as_ref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            runner::emit_waiting(&self.event_sink, &self.db, &row.workflow_id, next_run);
        }
        self.event_sink.emit("scheduler-ready", serde_json::json!({
            "job_count": job_count,
            "timestamp": Utc::now().to_rfc3339(),
        }));
    }

    fn compute_fresh_next_run(&self, row: &ScheduledJobRow) -> Option<DateTime<Utc>> {
        let trigger: TriggerKind = serde_json::from_str(&row.trigger_kind).ok()?;
        match trigger {
            TriggerKind::Interval { secs } => {
                delta_from_secs(secs).and_then(|d| Utc::now().checked_add_signed(d))
            }
            TriggerKind::Cron { ref expr } => {
                let delay = next_cron_delay_secs(expr, &Utc::now()).ok()?;
                delta_from_secs(delay).and_then(|d| Utc::now().checked_add_signed(d))
            }
            TriggerKind::Once { run_at } => Some(run_at),
            TriggerKind::Webhook { .. } | TriggerKind::Manual | TriggerKind::Plugin { .. } => None,
        }
    }

    fn arm_job_internal(
        &self,
        workflow_id:      &str,
        trigger_override: Option<TriggerKind>,
        fire_immediately: bool,
        rt:               &tokio::runtime::Handle,
    ) -> Result<(), SchedulerError> {
        let db         = Arc::clone(&self.db);
        let registry   = Arc::clone(&self.registry);
        let cred_store = Arc::clone(&self.cred_store);
        let event_sink = Arc::clone(&self.event_sink);
        let jobs_map   = Arc::clone(&self.jobs);
        let ports_map  = Arc::clone(&self.webhook_ports);
        let wf_id      = workflow_id.to_string();
        let env_allowlist = self.env_allowlist.clone();
        let shell_exec_disabled = self.shell_exec_disabled;
        let code_exec_disabled  = self.code_exec_disabled;
        let database_exec_disabled = self.database_exec_disabled;
        let caller_is_admin = self.caller_is_admin;
        let code_sandbox_enabled = self.code_sandbox_enabled;
        let code_max_memory_mb   = self.code_max_memory_mb;
        let parallel_execution   = self.parallel_execution;
        let max_concurrent_nodes = self.max_concurrent_nodes;
        let server_max_duration_secs = self.server_max_duration_secs;
        let file_sandbox_dir = self.file_sandbox_dir.clone();
        let plugin_dir       = self.plugin_dir.read().unwrap_or_else(|e| e.into_inner()).clone();
        let run_semaphore = Arc::clone(&self.run_semaphore);
        let shutting_down = Arc::clone(&self.shutting_down);
        let active_runs   = Arc::clone(&self.active_runs);
        let run_cancels   = Arc::clone(&self.run_cancels);

        let trigger = if let Some(t) = trigger_override {
            t
        } else {
            let row = db.scheduler_get(&wf_id)
                .map_err(|e| SchedulerError::Other { message: e })?
                .ok_or(SchedulerError::WorkflowNotFound)?;
            serde_json::from_str::<TriggerKind>(&row.trigger_kind)
                .map_err(|e| SchedulerError::Other { message: e.to_string() })?
        };

        // Warn only: a job that runs a dangerous node type unattended must leave a trace.
        let stored = db.load_workflow_json(&wf_id).and_then(|json| {
            let json = json.ok_or_else(|| "workflow JSON not found".to_string())?;
            Workflow::from_json(&json).map_err(|e| e.to_string())
        });
        match stored {
            Ok(wf) => {
                let dangerous = crate::nodes::dangerous_node_types_present(&wf.nodes);
                if !dangerous.is_empty() {
                    tracing::warn!(
                        workflow_id = %wf_id,
                        node_types  = ?dangerous,
                        "scheduler: workflow contains dangerous node type(s) that will execute \
                         unattended on every scheduled run"
                    );
                }
            }
            Err(e) => tracing::warn!(
                workflow_id = %wf_id,
                error = %e,
                "scheduler: dangerous-node check skipped"
            ),
        }

        if let TriggerKind::Webhook { port, .. } = &trigger {
            claim_webhook_port(&*db, &ports_map, &wf_id, *port)?;
        }

        let exec_lock = Arc::clone(lock(&self.exec_locks).entry(wf_id.clone()).or_default());

        // Held across the spawn so the task cannot look for its slot before it exists.
        let mut jobs = lock(&self.jobs);
        let handle = rt.spawn(async move {
            // Built inside the task: dropping a never-polled future must not lock `jobs`.
            let _cleanup = SlotCleanup { jobs: jobs_map, ports: ports_map, wf_id: wf_id.clone() };
            runner::run_job_loop(
                wf_id, trigger, db, registry, cred_store,
                event_sink, exec_lock, fire_immediately, env_allowlist,
                shell_exec_disabled, code_exec_disabled, database_exec_disabled, caller_is_admin, code_sandbox_enabled,
                code_max_memory_mb, parallel_execution, max_concurrent_nodes,
                server_max_duration_secs, file_sandbox_dir, plugin_dir, run_semaphore,
                shutting_down, active_runs, run_cancels,
            ).await;
        });
        jobs.insert(workflow_id.to_string(), handle);
        Ok(())
    }

    /// Returns the current count of in-flight `executor.run()` calls.
    pub fn active_runs(&self) -> usize {
        self.active_runs.load(Ordering::SeqCst)
    }

    /// Graceful drain: stops new iterations and waits for in-flight runs to finish.
    ///
    /// Sets `shutting_down = true` so each trigger loop exits at its next check point.
    /// Polls `active_runs` every 100 ms. Timeout is taken from `server_max_duration_secs`
    /// (the `--max-workflow-duration-secs` flag); defaults to 30 s when not set.
    /// On timeout, falls back to `stop_all()` so the process never hangs on SIGTERM.
    ///
    /// **Does not affect `stop_job` or `stop_all` semantics** — those remain immediate
    /// hard-abort and are unchanged for the desktop Stop button and the API stop endpoint.
    pub async fn drain_all(&self) {
        use std::time::{Duration, Instant};
        self.shutting_down.store(true, Ordering::SeqCst);
        let timeout = self.server_max_duration_secs
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(30));
        let deadline = Instant::now() + timeout;
        loop {
            if self.active_runs.load(Ordering::SeqCst) == 0 {
                break;
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    "[scheduler] drain_all: timeout ({:?}) reached — aborting remaining runs",
                    timeout
                );
                self.stop_all();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn emit_stopped(&self, workflow_id: &str, row: Option<&ScheduledJobRow>) {
        let payload = SchedulerStatusEvent {
            workflow_id:   workflow_id.to_string(),
            workflow_name: row.map_or_else(|| workflow_id.to_string(), |r| r.workflow_name.clone()),
            status:        "stopped".to_string(),
            run_count:     row.map_or(0, |r| r.run_count),
            last_run_at:   row.and_then(|r| r.last_run_at.clone()),
            next_run_at:   None,
            last_error:    None,
            trigger_type:  row.and_then(|r| r.trigger_type()),
            last_result:   None,
        };
        self.event_sink.emit("scheduler-status",
            serde_json::to_value(payload).unwrap_or_default());
    }
}

/// Frees a job's slot and webhook port when its task ends by itself, by returning or
/// panicking. A no-op once `stop_job` or `stop_all` removed the entry, including when
/// a newer job now owns it.
struct SlotCleanup {
    jobs:  JobMap,
    ports: PortMap,
    wf_id: String,
}

impl Drop for SlotCleanup {
    fn drop(&mut self) {
        if std::thread::panicking() {
            tracing::error!(workflow_id = %self.wf_id, "scheduler: job task panicked");
        }
        let mut jobs = lock(&self.jobs);
        if !jobs.get(&self.wf_id).is_some_and(|h| Some(h.id()) == tokio::task::try_id()) {
            return;
        }
        jobs.remove(&self.wf_id);
        lock(&self.ports).retain(|_, holder| *holder != self.wf_id);
    }
}

/// A port held by `workflow_id` itself is not a conflict.
fn port_conflict(
    db:          &dyn SchedulerDb,
    ports:       &HashMap<u16, String>,
    workflow_id: &str,
    port:        u16,
) -> Result<(), SchedulerError> {
    match ports.get(&port) {
        Some(holder_id) if holder_id != workflow_id => {
            let holder_name = db.scheduler_get(holder_id)
                .ok().flatten()
                .map(|r| r.workflow_name)
                .unwrap_or_else(|| holder_id.clone());
            Err(SchedulerError::PortConflict(PortConflict {
                port,
                held_by_workflow_id:   holder_id.clone(),
                held_by_workflow_name: holder_name,
            }))
        }
        _ => Ok(()),
    }
}

fn check_webhook_port(
    db:          &dyn SchedulerDb,
    ports:       &Mutex<HashMap<u16, String>>,
    workflow_id: &str,
    port:        u16,
) -> Result<(), SchedulerError> {
    port_conflict(db, &lock(ports), workflow_id, port)
}

/// Binds and drops the port, to catch holders outside the scheduler's registry (a
/// manual run's listener or another process). Another process can still take the port
/// before the job loop binds it.
fn probe_port_is_free(port: u16) -> Result<(), SchedulerError> {
    std::net::TcpListener::bind(("127.0.0.1", port))
        .map(|_| ())
        .map_err(|e| SchedulerError::PortConflict(PortConflict {
            port,
            held_by_workflow_id:   String::new(),
            held_by_workflow_name: format!("another process on this machine ({e})"),
        }))
}

/// Checks, probes and records the claim under one lock.
fn claim_webhook_port(
    db:          &dyn SchedulerDb,
    ports:       &Mutex<HashMap<u16, String>>,
    workflow_id: &str,
    port:        u16,
) -> Result<(), SchedulerError> {
    let mut ports = lock(ports);
    port_conflict(db, &ports, workflow_id, port)?;
    probe_port_is_free(port)?;
    ports.insert(port, workflow_id.to_string());
    Ok(())
}

/// First node, in `workflow.nodes` order, that no wire or failure route leads into.
fn entry_node(workflow: &Workflow) -> Option<&WorkflowNode> {
    let has_incoming: std::collections::HashSet<&str> = workflow.edges
        .iter()
        .flat_map(|e| std::iter::once(e.to_node.as_str()).chain(e.on_failure.as_deref()))
        .collect();
    workflow.nodes.iter().find(|n| !has_incoming.contains(n.id.as_str()))
}

pub fn extract_trigger(workflow: &Workflow) -> Result<TriggerKind, String> {
    let node = entry_node(workflow).ok_or_else(|| "Workflow has no entry node".to_string())?;

    match node.node_type_id.as_str() {
        "schedule" => {
            let mode = node.config["mode"].as_str().unwrap_or("interval");
            match mode {
                "interval" => {
                    let secs = node.config["interval_secs"].as_u64().unwrap_or(60);
                    Ok(TriggerKind::Interval { secs: secs.max(10) })
                }
                "cron" => {
                    let expr = node.config["cron_expr"].as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "cron_expr is required for cron mode".to_string())?;
                    Ok(TriggerKind::Cron { expr: expr.to_string() })
                }
                "once" => {
                    let run_at_str = node.config["run_at"].as_str()
                        .ok_or_else(|| "run_at is required for once mode".to_string())?;
                    let run_at = chrono::DateTime::parse_from_rfc3339(run_at_str)
                        .map_err(|e| format!("Invalid run_at timestamp: {}", e))?
                        .with_timezone(&Utc);
                    Ok(TriggerKind::Once { run_at })
                }
                other => Err(format!("Unknown schedule mode: {}", other)),
            }
        }
        "webhook" => {
            let port = crate::nodes::webhook::parse_port(&node.config["port"])
                .map_err(|e| e.message)?;
            if port < 1024 {
                return Err("Webhook port must be 1024 or higher (privileged ports require root)".to_string());
            }
            let path   = crate::nodes::webhook::normalize_path(node.config["path"].as_str());
            let method = crate::nodes::webhook::normalize_method(node.config["method"].as_str());
            let secret = node.config["secret"].as_str().unwrap_or("").to_string();
            let dedup_window_secs = node.config["dedup_window_secs"].as_u64().unwrap_or(0);
            let validate_timestamp = crate::nodes::util::cfg_bool_opt(&node.config["validate_timestamp"], "validate_timestamp")
                .map_err(|e| e.message)?
                .unwrap_or(false);
            Ok(TriggerKind::Webhook { port, path, method, secret, dedup_window_secs, validate_timestamp })
        }
        "manual_trigger" => Ok(TriggerKind::Manual),
        // Whether a trigger plugin exists for the type is checked when the job loop starts.
        other => Ok(TriggerKind::Plugin {
            type_id: other.to_string(),
            config:  node.config.to_string(),
        }),
    }
}

/// `None` when `secs` is beyond what `chrono::Duration` can hold, where
/// `chrono::Duration::seconds` would panic instead.
fn delta_from_secs(secs: u64) -> Option<chrono::Duration> {
    chrono::Duration::try_seconds(i64::try_from(secs).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::CURRENT_VERSION;
    use crate::model::{NodeType, WorkflowEdge};

    #[derive(Default)]
    struct MockDb {
        rows: Mutex<HashMap<String, ScheduledJobRow>>,
        workflow_json: Option<String>,
    }

    impl MockDb {
        fn with_row(workflow_id: &str, workflow_name: &str) -> Self {
            let db = MockDb::default();
            lock(&db.rows).insert(workflow_id.to_string(), ScheduledJobRow {
                workflow_id:   workflow_id.to_string(),
                workflow_name: workflow_name.to_string(),
                trigger_kind:  "{}".to_string(),
                status:        "stopped".to_string(),
                always_on:     false,
                run_count:     3,
                last_run_at:   Some("2026-01-02T00:00:00Z".to_string()),
                next_run_at:   None,
                last_error:    None,
                created_at:    "2026-01-01T00:00:00Z".to_string(),
            });
            db
        }

        fn with_schedule(config: serde_json::Value) -> Self {
            let wf = workflow(vec![node("start", "schedule", config)], vec![]);
            MockDb {
                workflow_json: Some(serde_json::to_string(&wf).unwrap()),
                ..MockDb::with_row("wf", "wf")
            }
        }
    }

    impl SchedulerDb for MockDb {
        fn scheduler_list_active(&self) -> Result<Vec<ScheduledJobRow>, String> { Ok(vec![]) }
        fn scheduler_list_all(&self) -> Result<Vec<ScheduledJobRow>, String> { Ok(vec![]) }
        fn scheduler_upsert(&self, row: &ScheduledJobRow) -> Result<(), String> {
            lock(&self.rows).insert(row.workflow_id.clone(), row.clone());
            Ok(())
        }
        fn scheduler_update_run(
            &self,
            _workflow_id: &str,
            _success:     bool,
            _error_msg:   Option<&str>,
            _next_run_at: Option<&str>,
        ) -> Result<(), String> { Ok(()) }
        fn scheduler_set_status(&self, _workflow_id: &str, _status: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_clear_next_run(&self, _workflow_id: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_update_next_run_at(&self, _workflow_id: &str, _next_run_at: &str) -> Result<(), String> { Ok(()) }
        fn scheduler_get(&self, workflow_id: &str) -> Result<Option<ScheduledJobRow>, String> {
            Ok(lock(&self.rows).get(workflow_id).cloned())
        }
        fn load_workflow_json(&self, _workflow_id: &str) -> Result<Option<String>, String> {
            // Widens the window two concurrent starts would race through.
            std::thread::sleep(std::time::Duration::from_millis(20));
            Ok(self.workflow_json.clone())
        }
    }

    struct NoCreds;
    #[async_trait::async_trait]
    impl CredentialResolver for NoCreds {
        async fn resolve(&self, _id: &str) -> Result<crate::executor::SecretString, crate::executor::CredentialResolveError> {
            Err(crate::executor::CredentialResolveError::NotFound)
        }
    }

    struct NullSink;
    impl EventSink for NullSink {
        fn emit(&self, _event: &str, _payload: serde_json::Value) {}
    }

    fn daemon(db: MockDb) -> SchedulerDaemon {
        SchedulerDaemon::new(
            Arc::new(db),
            Arc::new(Reloadable::new(NodeRegistry::new())),
            Arc::new(NoCreds),
            Arc::new(NullSink),
        )
    }

    fn node(id: &str, type_id: &str, config: serde_json::Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            node_type_id: type_id.to_string(),
            node_type: NodeType::Utility,
            name: id.to_string(),
            config,
            credentials: HashMap::new(),
            input_schema: serde_json::json!({}),
            output_schema: serde_json::json!({}),
            retry: Default::default(),
            fallback_node: None,
            disabled: false,
            position: Default::default(),
        }
    }

    fn workflow(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> Workflow {
        Workflow {
            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: "wf".to_string(),
            name: "wf".to_string(),
            description: String::new(),
            nodes,
            edges,
            metadata: Default::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: false,
            max_concurrent_nodes: None,
            settings: Default::default(),
        }
    }

    fn far_future_once() -> serde_json::Value {
        serde_json::json!({"mode": "once", "run_at": "2999-01-01T00:00:00Z"})
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_starts_of_one_workflow_arm_a_single_job() {
        let daemon = Arc::new(daemon(MockDb::with_schedule(far_future_once())));
        let starts: Vec<_> = (0..2)
            .map(|_| {
                let daemon = Arc::clone(&daemon);
                tokio::task::spawn_blocking(move || daemon.start_job("wf", None, None))
            })
            .collect();
        let mut results = Vec::new();
        for start in starts {
            results.push(start.await.unwrap());
        }
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "{results:?}");
        assert!(results.iter().any(|r| matches!(r, Err(SchedulerError::AlreadyRunning))));
        daemon.stop_all();
    }

    #[tokio::test]
    async fn restarting_a_job_keeps_its_creation_time_and_run_history() {
        let daemon = daemon(MockDb::with_schedule(far_future_once()));
        daemon.start_job("wf", None, None).unwrap();
        let row = daemon.get_job("wf").unwrap().unwrap();
        assert_eq!(row.created_at, "2026-01-01T00:00:00Z");
        assert_eq!(row.last_run_at.as_deref(), Some("2026-01-02T00:00:00Z"));
        assert_eq!(row.run_count, 3);
        daemon.stop_all();
    }

    #[tokio::test]
    async fn an_invalid_cron_expression_is_refused_before_the_job_is_armed() {
        let daemon = daemon(MockDb::with_schedule(serde_json::json!({"mode": "cron", "cron_expr": "nope"})));
        assert!(matches!(daemon.start_job("wf", None, None), Err(SchedulerError::Other { .. })));
        assert!(lock(&daemon.jobs).is_empty());
        assert_eq!(daemon.get_job("wf").unwrap().unwrap().status, "stopped");
    }

    #[test]
    fn an_oversized_run_limit_is_clamped_to_what_the_semaphore_accepts() {
        let daemon = daemon(MockDb::default()).with_max_concurrent_runs(usize::MAX);
        assert_eq!(daemon.run_semaphore.available_permits(), Semaphore::MAX_PERMITS);
    }

    /// Runs a task holding a `SlotCleanup` for "wf" to its end, and returns what is left.
    async fn end_job_task(owns_slot: bool, panics: bool) -> (JobMap, PortMap) {
        let jobs: JobMap = Default::default();
        let ports: PortMap = Arc::new(Mutex::new(HashMap::from([
            (9000u16, "wf".to_string()),
            (9001u16, "other".to_string()),
        ])));
        let cleanup = SlotCleanup { jobs: Arc::clone(&jobs), ports: Arc::clone(&ports), wf_id: "wf".to_string() };
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _cleanup = cleanup;
            wait.await.unwrap();
            assert!(!panics, "job task panic");
        });
        let ended = if owns_slot {
            lock(&jobs).insert("wf".to_string(), task);
            go.send(()).unwrap();
            while !lock(&jobs).is_empty() {
                tokio::task::yield_now().await;
            }
            return (jobs, ports);
        } else {
            lock(&jobs).insert("wf".to_string(), tokio::spawn(async {}));
            go.send(()).unwrap();
            task.await
        };
        assert_eq!(ended.is_err(), panics);
        (jobs, ports)
    }

    #[tokio::test]
    async fn a_job_task_that_returns_or_panics_releases_its_slot_and_port_only() {
        for panics in [false, true] {
            let (jobs, ports) = end_job_task(true, panics).await;
            assert!(lock(&jobs).is_empty());
            assert_eq!(*lock(&ports), HashMap::from([(9001u16, "other".to_string())]));
        }
    }

    #[tokio::test]
    async fn a_replaced_job_task_leaves_the_newer_slot_and_port_alone() {
        let (jobs, ports) = end_job_task(false, false).await;
        assert_eq!(lock(&jobs).len(), 1);
        assert_eq!(lock(&ports).len(), 2);
    }

    #[test]
    fn delta_from_secs_rejects_values_chrono_cannot_hold() {
        assert_eq!(delta_from_secs(90), Some(chrono::Duration::seconds(90)));
        assert_eq!(delta_from_secs(i64::MAX as u64), None);
        assert_eq!(delta_from_secs(u64::MAX), None);
    }

    #[test]
    fn server_max_duration_is_clamped_to_the_executor_range() {
        let daemon = || daemon(MockDb::default());
        assert_eq!(daemon().with_server_max_duration_secs(Some(u64::MAX)).server_max_duration_secs, Some(86400));
        assert_eq!(daemon().with_server_max_duration_secs(Some(1)).server_max_duration_secs, Some(10));
        assert_eq!(daemon().with_server_max_duration_secs(None).server_max_duration_secs, None);
    }

    #[test]
    fn check_webhook_port_allows_a_free_or_own_port() {
        let db = MockDb::default();
        let ports = Mutex::new(HashMap::from([(4000u16, "wf-a".to_string())]));
        assert!(check_webhook_port(&db, &ports, "wf-a", 4000).is_ok());
        assert!(check_webhook_port(&db, &ports, "wf-a", 4001).is_ok());
    }

    #[test]
    fn check_webhook_port_rejects_conflict_with_other_workflow() {
        let db = MockDb::with_row("wf-b", "Workflow B");
        let mut map = HashMap::new();
        map.insert(4000u16, "wf-b".to_string());
        let ports = Mutex::new(map);
        match check_webhook_port(&db, &ports, "wf-a", 4000) {
            Err(SchedulerError::PortConflict(conflict)) => {
                assert_eq!(conflict.port, 4000);
                assert_eq!(conflict.held_by_workflow_id, "wf-b");
                assert_eq!(conflict.held_by_workflow_name, "Workflow B");
            }
            other => panic!("expected PortConflict, got {:?}", other),
        }
    }

    #[test]
    fn claim_webhook_port_claims_free_port_and_updates_registry() {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .expect("failed to bind an ephemeral port for the test")
            .local_addr().expect("failed to read local_addr").port();
        let db = MockDb::with_row("wf-a", "Workflow A");
        let ports: Mutex<HashMap<u16, String>> = Mutex::new(HashMap::new());
        assert!(claim_webhook_port(&db, &ports, "wf-a", port).is_ok());
        assert_eq!(
            ports.lock().unwrap().get(&port),
            Some(&"wf-a".to_string()),
            "a successful claim must actually insert — this only holds if the check \
             and the insert happen under the same lock acquisition"
        );
    }

    #[test]
    fn claim_webhook_port_conflict_does_not_insert() {
        let db = MockDb::with_row("wf-b", "Workflow B");
        let mut map = HashMap::new();
        map.insert(4000u16, "wf-b".to_string());
        let ports = Mutex::new(map);
        match claim_webhook_port(&db, &ports, "wf-a", 4000) {
            Err(SchedulerError::PortConflict(conflict)) => {
                assert_eq!(conflict.held_by_workflow_id, "wf-b");
            }
            other => panic!("expected PortConflict, got {:?}", other),
        }
        assert_eq!(
            ports.lock().unwrap().get(&4000),
            Some(&"wf-b".to_string()),
            "a rejected claim must not overwrite the existing holder"
        );
    }

    #[test]
    fn probe_port_is_free_accepts_a_genuinely_free_port() {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .expect("failed to bind an ephemeral port for the test")
            .local_addr().expect("failed to read local_addr").port();
        assert!(probe_port_is_free(port).is_ok());
    }

    #[test]
    fn probe_port_is_free_rejects_a_port_held_by_a_real_listener() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .expect("failed to bind an ephemeral port for the test");
        let port = listener.local_addr().expect("failed to read local_addr").port();

        match probe_port_is_free(port) {
            Err(SchedulerError::PortConflict(conflict)) => assert_eq!(conflict.port, port),
            other => panic!("expected PortConflict for a port a live listener already holds, got {:?}", other),
        }
    }

    #[test]
    fn claim_webhook_port_rejects_when_os_level_probe_fails_and_does_not_insert() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .expect("failed to bind an ephemeral port for the test");
        let port = listener.local_addr().expect("failed to read local_addr").port();

        let db = MockDb::with_row("wf-a", "Workflow A");
        let ports: Mutex<HashMap<u16, String>> = Mutex::new(HashMap::new());
        match claim_webhook_port(&db, &ports, "wf-a", port) {
            Err(SchedulerError::PortConflict(conflict)) => assert_eq!(conflict.port, port),
            other => panic!("expected PortConflict for a port a live listener already holds, got {:?}", other),
        }
        assert_eq!(
            ports.lock().unwrap().get(&port),
            None,
            "a claim rejected by the OS-level probe must not insert into the registry"
        );
    }
    #[test]
    fn on_failure_target_listed_first_is_not_mistaken_for_the_trigger() {
        let plain = |id: &str, type_id: &str| node(id, type_id, serde_json::json!({}));
        let wf = workflow(
            vec![plain("recovery", "http"), plain("start", "manual_trigger"), plain("work", "http")],
            vec![WorkflowEdge {
                id: "e1".to_string(),
                from_node: "start".to_string(),
                from_port: "output".to_string(),
                to_node: "work".to_string(),
                to_port: "input".to_string(),
                condition: None,
                on_success: None,
                on_failure: Some("recovery".to_string()),
            }],
        );
        assert!(matches!(extract_trigger(&wf), Ok(TriggerKind::Manual)));
    }

    #[test]
    fn webhook_validate_timestamp_is_read_from_node_config_and_bad_values_are_rejected() {
        let wf_with = |config| workflow(vec![node("hook", "webhook", config)], vec![]);

        let on = extract_trigger(&wf_with(serde_json::json!({"port": 3456, "validate_timestamp": true})));
        assert!(matches!(on, Ok(TriggerKind::Webhook { validate_timestamp: true, .. })), "got {on:?}");
        let unset = extract_trigger(&wf_with(serde_json::json!({"port": 3456})));
        assert!(matches!(unset, Ok(TriggerKind::Webhook { validate_timestamp: false, .. })), "got {unset:?}");
        assert!(extract_trigger(&wf_with(serde_json::json!({"port": 3456, "validate_timestamp": "maybe"}))).is_err());
    }
}
