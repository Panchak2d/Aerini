//! Scheduler data types shared by the engine and the server binary.
//!
//! Serde field names and tag values here are wire contracts with the TypeScript
//! frontend and server API clients; changing one breaks them.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerKind {
    /// Run every N seconds, forever.
    Interval { secs: u64 },
    /// Run on a cron schedule, forever.
    Cron { expr: String },
    /// Run once at a specific UTC time, then mark done.
    Once { run_at: DateTime<Utc> },
    /// Listen on a TCP port for HTTP requests; re-arm after each request.
    Webhook {
        port: u16,
        path: String,
        method: String,
        secret: String,
        /// Skips a request whose body was already seen within this many seconds (0 = off).
        #[serde(default)]
        dedup_window_secs: u64,
        /// Requires an `x-webhook-timestamp` header within five minutes of now.
        #[serde(default)]
        validate_timestamp: bool,
    },
    /// No automatic trigger — only fires via manual Run press.
    /// Background scheduling is not supported for this trigger type.
    Manual,
    /// Events from a trigger-capable WASM plugin. `type_id` is resolved against the
    /// plugin directory when the job is armed; `config` is the trigger node's
    /// configuration as a JSON object string, passed unchanged to `events(config)`.
    Plugin { type_id: String, config: String },
}

impl TriggerKind {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            TriggerKind::Interval { .. } => "Interval",
            TriggerKind::Cron { .. }     => "Cron",
            TriggerKind::Once { .. }     => "Once",
            TriggerKind::Webhook { .. }  => "Webhook",
            TriggerKind::Manual          => "Manual",
            TriggerKind::Plugin { .. }   => "Plugin",
        }
    }

    /// Returns true if this trigger can sustain an always-on background loop.
    pub fn is_schedulable(&self) -> bool {
        !matches!(self, TriggerKind::Manual)
    }

    /// Human-readable description for log output and server status pages.
    pub fn describe(&self) -> String {
        match self {
            TriggerKind::Interval { secs }          => format!("Every {} seconds", secs),
            TriggerKind::Cron { expr }              => format!("Cron: {}", expr),
            TriggerKind::Once { run_at }            => format!("Once at {}", run_at),
            TriggerKind::Webhook { port, path, .. } => format!("Webhook on :{}{}", port, path),
            TriggerKind::Manual                     => "Manual".to_string(),
            TriggerKind::Plugin { type_id, .. }     => format!("Plugin trigger: {}", type_id),
        }
    }
}

/// Mirrors the `scheduled_jobs` SQLite table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledJobRow {
    pub workflow_id:   String,
    pub workflow_name: String,
    /// JSON-serialised TriggerKind.
    pub trigger_kind:  String,
    /// "active" | "paused" | "done" | "error" | "stopped"
    pub status:        String,
    /// If true: auto-arms on every app launch without user interaction.
    pub always_on:     bool,
    pub run_count:     i64,
    pub last_run_at:   Option<String>,
    pub next_run_at:   Option<String>,
    pub last_error:    Option<String>,
    pub created_at:    String,
}

/// Replaces a webhook secret, or an unreadable `trigger_kind`, in a redacted row.
const REDACTED_WEBHOOK_SECRET: &str = "<redacted>";

impl ScheduledJobRow {
    /// The stored trigger's serde tag, or `None` if `trigger_kind` is not valid `TriggerKind` JSON.
    pub fn trigger_type(&self) -> Option<String> {
        let kind = serde_json::from_str::<TriggerKind>(&self.trigger_kind).ok()?;
        Some(match kind {
            TriggerKind::Interval { .. } => "interval",
            TriggerKind::Cron { .. }     => "cron",
            TriggerKind::Once { .. }     => "once",
            TriggerKind::Webhook { .. }  => "webhook",
            TriggerKind::Manual          => "manual",
            TriggerKind::Plugin { .. }   => "plugin",
        }.to_string())
    }

    /// Returns a copy that is safe to hand outside the engine (HTTP response, IPC reply).
    ///
    /// A `Webhook` trigger's `secret` becomes [`REDACTED_WEBHOOK_SECRET`], and a
    /// `trigger_kind` that is not valid `TriggerKind` JSON is replaced by the same
    /// placeholder, since it may still hold a secret. Engine code that arms listeners
    /// needs the real secret and reads rows straight from `SchedulerDb`.
    pub fn redacted(&self) -> Self {
        let trigger_kind = match serde_json::from_str::<TriggerKind>(&self.trigger_kind) {
            Ok(TriggerKind::Webhook { port, path, method, dedup_window_secs, validate_timestamp, .. }) => {
                serde_json::to_string(&TriggerKind::Webhook {
                    port,
                    path,
                    method,
                    secret: REDACTED_WEBHOOK_SECRET.to_string(),
                    dedup_window_secs,
                    validate_timestamp,
                })
                .unwrap_or_else(|_| REDACTED_WEBHOOK_SECRET.to_string())
            }
            Ok(_) => self.trigger_kind.clone(),
            Err(_) => REDACTED_WEBHOOK_SECRET.to_string(),
        };
        Self { trigger_kind, ..self.clone() }
    }
}

/// Emitted to the frontend on every state transition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerStatusEvent {
    pub workflow_id:   String,
    pub workflow_name: String,
    /// "waiting" | "running" | "done" | "error" | "stopped"
    pub status:        String,
    pub run_count:     i64,
    pub last_run_at:   Option<String>,
    pub next_run_at:   Option<String>,
    pub last_error:    Option<String>,
    /// `"interval" | "cron" | "once" | "webhook" | "manual" | "plugin"`.
    /// `None` when the job row is missing or its stored trigger can't be parsed.
    pub trigger_type:  Option<String>,
    /// The full `WorkflowResult`, set only on the post-run emission in `fire_once_with_vars`.
    pub last_result:   Option<serde_json::Value>,
}

/// Lets the frontend show the port-conflict modal instead of a generic error toast.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortConflict {
    pub port:                    u16,
    pub held_by_workflow_id:   String,
    pub held_by_workflow_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Error)]
#[serde(tag = "error_kind", rename_all = "snake_case")]
pub enum SchedulerError {
    #[error("port {} is already in use by \"{}\"", .0.port, .0.held_by_workflow_name)]
    PortConflict(PortConflict),
    #[error("workflow not found")]
    WorkflowNotFound,
    #[error("workflow is not schedulable (no Schedule, Webhook, or trigger-plugin trigger)")]
    NotSchedulable,
    #[error("workflow is already running")]
    AlreadyRunning,
    #[error("{message}")]
    Other { message: String },
}

impl From<SchedulerError> for String {
    fn from(e: SchedulerError) -> String {
        serde_json::to_string(&e).unwrap_or_else(|_| "scheduler_error".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_with_trigger(trigger: &TriggerKind) -> ScheduledJobRow {
        ScheduledJobRow {
            workflow_id:   "wf-1".to_string(),
            workflow_name: "Test Workflow".to_string(),
            trigger_kind:  serde_json::to_string(trigger).unwrap(),
            status:        "active".to_string(),
            always_on:     false,
            run_count:     0,
            last_run_at:   None,
            next_run_at:   None,
            last_error:    None,
            created_at:    "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn trigger_type_names_each_kind_and_is_none_for_unparseable_json() {
        assert_eq!(row_with_trigger(&TriggerKind::Interval { secs: 5 }).trigger_type().as_deref(), Some("interval"));
        assert_eq!(row_with_trigger(&TriggerKind::Manual).trigger_type().as_deref(), Some("manual"));
        let plugin = TriggerKind::Plugin { type_id: "p".to_string(), config: "{}".to_string() };
        assert_eq!(row_with_trigger(&plugin).trigger_type().as_deref(), Some("plugin"));
        let mut bad = row_with_trigger(&TriggerKind::Manual);
        bad.trigger_kind = "not json".to_string();
        assert_eq!(bad.trigger_type(), None);
    }

    #[test]
    fn redacted_strips_webhook_secret_but_keeps_port_path_method() {
        let trigger = TriggerKind::Webhook {
            port:   3456,
            path:   "/hook".to_string(),
            method: "POST".to_string(),
            secret: "super-secret-value".to_string(),
            dedup_window_secs: 0,
            validate_timestamp: false,
        };
        let row      = row_with_trigger(&trigger);
        let redacted = row.redacted();

        let parsed: TriggerKind = serde_json::from_str(&redacted.trigger_kind).unwrap();
        match parsed {
            TriggerKind::Webhook { port, path, method, secret, .. } => {
                assert_eq!(port, 3456);
                assert_eq!(path, "/hook");
                assert_eq!(method, "POST");
                assert_eq!(secret, REDACTED_WEBHOOK_SECRET);
                assert_ne!(secret, "super-secret-value");
            }
            other => panic!("expected Webhook trigger, got {:?}", other),
        }
    }

    #[test]
    fn webhook_json_predating_dedup_window_secs_deserializes_with_default_zero() {
        let legacy_json = r#"{"kind":"webhook","port":3456,"path":"/hook","method":"POST","secret":"s"}"#;
        let trigger: TriggerKind = serde_json::from_str(legacy_json)
            .expect("pre-dedup persisted rows must still deserialize");
        match trigger {
            TriggerKind::Webhook { dedup_window_secs, validate_timestamp, .. } => {
                assert_eq!(dedup_window_secs, 0);
                assert!(!validate_timestamp);
            }
            other => panic!("expected Webhook trigger, got {:?}", other),
        }
    }

    #[test]
    fn redacted_leaves_every_other_field_untouched() {
        let trigger  = TriggerKind::Interval { secs: 60 };
        let mut row  = row_with_trigger(&trigger);
        row.run_count   = 7;
        row.last_error  = Some("boom".to_string());
        row.always_on   = true;
        let redacted = row.redacted();
        assert_eq!(redacted.workflow_id, row.workflow_id);
        assert_eq!(redacted.workflow_name, row.workflow_name);
        assert_eq!(redacted.status, row.status);
        assert_eq!(redacted.always_on, row.always_on);
        assert_eq!(redacted.run_count, row.run_count);
        assert_eq!(redacted.last_error, row.last_error);
        assert_eq!(redacted.created_at, row.created_at);
        assert_eq!(redacted.trigger_kind, row.trigger_kind);
    }

    #[test]
    fn redacted_replaces_an_unparseable_trigger_kind() {
        let mut row = row_with_trigger(&TriggerKind::Manual);
        row.trigger_kind = r#"{"kind":"webhook","secret":"super-secret-value"}"#.to_string();
        let redacted = row.redacted();
        assert_eq!(redacted.trigger_kind, REDACTED_WEBHOOK_SECRET);
        assert_eq!(redacted.trigger_type(), None);
    }
}
