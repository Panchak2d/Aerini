//! Core data model — serde types shared across the engine, Tauri shell, and server binary.
//!
//! All field names in these types are part of the **wire contract** between Rust and the
//! TypeScript frontend. Do not rename fields without a coordinated frontend update.
//!
//! # Key types
//!
//! - [`Workflow`] — top-level document stored in SQLite and exchanged over IPC.
//! - [`WorkflowNode`] — a single node on the canvas; holds `params` as freeform JSON.
//! - [`WorkflowEdge`] — a directed connection between two nodes; may carry `condition`,
//!   `on_success`, and `on_failure` routing targets.
//! - [`ExecutionContext`] — read-only snapshot passed to nodes at execute time.
//! - [`RetryPolicy`] — per-node retry configuration; default is 1 attempt (no retry).
//!
//! # RetryPolicy default
//!
//! The default is intentionally 1 attempt (no automatic retry): a node with side
//! effects (email, HTTP POST) must not silently execute more than once on failure
//! unless the workflow author explicitly opts in via the Retry UI.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::executor::SecretString;

// ── Node type category ────────────────────────────────────────────────────────

/// Palette category for a node type.
///
/// Controls which section of the node picker the node appears in.
/// Has no effect on execution behavior — the executor treats all categories identically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum NodeType {
    Action,
    Ai,
    Logic,
    Utility,
}

// ── Retry policy ──────────────────────────────────────────────────────────────

/// Per-node retry configuration.
///
/// The executor re-attempts a node that returns a *recoverable* failure up to
/// `max_attempts` times. Nodes returning an unrecoverable error are never retried
/// regardless of this setting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RetryPolicy {
    /// Total attempts allowed, including the first. `1` means no automatic retry.
    pub max_attempts: u32,
    /// Fixed wait between attempts in milliseconds.
    pub backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        // 1 attempt = no automatic retry. Users opt into retries via the Retry UI —
        // a node with side effects (email, HTTP POST) must not silently retry
        // without the workflow author choosing that explicitly.
        Self { max_attempts: 1, backoff_ms: 500 }
    }
}

// ── Canvas position (stored with node, ignored by executor) ──────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CanvasPosition {
    pub x: f64,
    pub y: f64,
}

// ── Canvas annotations (stored with the workflow, ignored by executor) ───────

/// Most annotations a workflow keeps; extras are dropped on load.
pub const MAX_ANNOTATIONS: usize = 500;
/// Longest annotation `text`, in characters; longer text is cut on load.
pub const MAX_ANNOTATION_TEXT: usize = 10_000;
/// Longest annotation `title`, in characters; a longer title is cut on load.
pub const MAX_ANNOTATION_TITLE: usize = 120;

fn default_annotation_kind() -> String { "note".to_string() }

/// A sticky note or group frame drawn on the canvas. It is never executed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Annotation {
    /// Unique ID within this workflow.
    pub id: String,
    /// `"note"` (a sticky note) or `"frame"` (a titled box that groups nodes).
    #[serde(default = "default_annotation_kind")]
    pub kind: String,
    /// Left edge on the canvas.
    pub x: f64,
    /// Top edge on the canvas.
    pub y: f64,
    /// Width in canvas units. Absent means the default for the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    /// Height in canvas units. Absent means a note grows to fit its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
    /// A note's text. Supports **bold**, [links](https://example.com), `- [ ]` checkboxes and a leading `# ` heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A frame's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// One of default, yellow, blue, green or red. Anything else is shown as default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Text size: one of s, m, l or xl. Absent or anything else is shown as m. A note's size applies to its text; a frame's, to its title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

fn truncate_chars(s: &mut String, max: usize) {
    if let Some((idx, _)) = s.char_indices().nth(max) {
        s.truncate(idx);
    }
}

// ── Workflow-level Chat Panel settings ────────────────────────────────────────

/// Per-workflow Chat Panel feature toggles, configured in the Workflow Settings
/// modal and enforced by `ChatPanel.applyToggles()` on the frontend.
///
/// `#[serde(default)]` at the struct level means each field independently falls
/// back to its `Default` value when absent, so a workflow saved before a toggle
/// existed still deserializes. Adding a field this way needs no schema
/// migration, but a build that predates the field drops it the next time it
/// saves the workflow (see [`Workflow`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
#[cfg_attr(feature = "schema", schemars(description = "Chat panel feature toggles. Omitted fields use their defaults."))]
pub struct ChatSettings {
    /// Show the paperclip attach button in the Chat panel. Default OFF.
    pub allow_attachments: bool,
    /// Render image bubbles for media_batch AI replies. Default ON.
    pub allow_image_responses: bool,
    /// Max characters accepted per chat message. Default 2000.
    pub max_message_length: u32,
    /// Persist chat sessions to local storage across app restarts. Default ON.
    pub session_persistence: bool,
    /// Show the "Built with Aerini" footer in the Chat panel. Default ON.
    pub show_branding: bool,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            allow_attachments:     false,
            allow_image_responses: true,
            max_message_length:    2000,
            session_persistence:   true,
            show_branding:         true,
        }
    }
}

/// Top-level container for workflow-scoped feature settings.
/// Currently holds only `chat`; structured as its own type so future
/// non-chat settings groups can be added without another top-level
/// `Workflow` field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
#[cfg_attr(feature = "schema", schemars(description = "Workflow-scoped feature settings. Currently holds only chat."))]
pub struct WorkflowSettings {
    pub chat: ChatSettings,
}

// ── Workflow node ─────────────────────────────────────────────────────────────

/// A single node instance on the workflow canvas.
///
/// `node_type_id` determines which registered [`crate::node::Node`] implementation is
/// invoked. `config` holds the user-provided parameter values as freeform JSON;
/// the node's `execute()` method deserializes the fields it needs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(description = "One node instance in a workflow. node_type_id picks the node implementation and config holds its settings."))]
pub struct WorkflowNode {
    /// Unique ID within this workflow (e.g. "node_abc123").
    pub id: String,

    /// Which registered node IMPLEMENTATION to use (e.g. "http_request").
    /// Multiple `WorkflowNode`s may share the same `node_type_id`.
    pub node_type_id: String,

    /// UI category for display.
    pub node_type: NodeType,

    /// Human label shown on the canvas block.
    pub name: String,

    /// Static config for this node instance (filled in via the config panel).
    #[serde(default)]
    pub config: Value,

    /// Named credential references (e.g. { "api_key": "openai_prod" }).
    /// Values are credential IDs — the actual secrets are looked up at runtime.
    #[serde(default)]
    pub credentials: HashMap<String, String>,

    /// JSON Schema the node's input must match.
    pub input_schema: Value,

    /// JSON Schema the node's output must match.
    pub output_schema: Value,

    #[serde(default)]
    pub retry: RetryPolicy,

    /// Reserved for future use — not read by the executor in the current version.
    #[serde(default)]
    pub fallback_node: Option<String>,

    /// When true, the executor skips this node and activates its successors
    /// as if it ran successfully with empty output. Existing workflows without
    /// this field deserialize with disabled = false (fully backwards compatible).
    #[serde(default)]
    pub disabled: bool,

    /// Visual position on the canvas — not used by the executor.
    #[serde(default)]
    pub position: CanvasPosition,
}

// ── Workflow edge ─────────────────────────────────────────────────────────────

/// A directed connection between two nodes on the workflow canvas.
///
/// The executor uses `from_port` to determine which edge to follow after a node
/// produces output. Multi-output nodes (e.g. `if_condition`, `switch`) write a
/// `branch` key to their output; the executor matches that value against `from_port`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WorkflowEdge {
    /// Unique ID for this edge (used by canvas to track connectors).
    pub id: String,
    pub from_node: String,
    /// Output port name on the source node (e.g. "output", "on_true").
    pub from_port: String,
    pub to_node: String,
    /// Input port name on the target node (e.g. "input").
    pub to_port: String,
    /// Optional expression evaluated by the frontend canvas to control edge visibility.
    /// Not evaluated by the executor — routing is determined by `from_port` alone.
    #[serde(default)]
    pub condition: Option<String>,
    /// Alternate target node activated when the source node succeeds.
    /// Used by the graph builder to register additional reachability edges.
    #[serde(default)]
    pub on_success: Option<String>,
    /// Target node activated when the source node fails after all retry attempts.
    /// When set, the executor routes the failure here instead of aborting the run.
    #[serde(default)]
    pub on_failure: Option<String>,
}

// ── Workflow metadata ─────────────────────────────────────────────────────────

#[cfg(feature = "schema")]
fn date_time_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({ "type": "string", "format": "date-time" })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WorkflowMetadata {
    pub author: String,
    #[cfg_attr(feature = "schema", schemars(schema_with = "date_time_schema"))]
    pub created_at: DateTime<Utc>,
    #[cfg_attr(feature = "schema", schemars(schema_with = "date_time_schema"))]
    pub updated_at: DateTime<Utc>,
    pub version: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub collection_id: Option<String>,
}

impl Default for WorkflowMetadata {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            author: "user".to_string(),
            created_at: now,
            updated_at: now,
            version: "1.0.0".to_string(),
            tags: vec![],
            collection_id: None,
        }
    }
}

// ── Root workflow document ────────────────────────────────────────────────────

use crate::migration::CURRENT_VERSION;

fn default_schema_version() -> String { CURRENT_VERSION.to_string() }

/// The root workflow document.
///
/// Stored as JSON in SQLite and exchanged over Tauri IPC and the server API.
/// Use [`Workflow::from_json`] to deserialize — it applies any pending schema
/// migrations before deserializing. Field names are part of the wire contract
/// with the TypeScript frontend; do not rename without a coordinated frontend update.
///
/// Keys this build does not know are ignored on load and not written back, so a
/// build that predates a field loses it on its next save. A field added with
/// `#[serde(default)]` keeps `schema_version` unchanged; bump the version
/// instead when losing the field in an older build is not acceptable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(description = "A workflow document: nodes, the connections (edges) between them, and workflow-level settings. A file with an older schema_version is migrated when it is loaded."))]
pub struct Workflow {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub nodes: Vec<WorkflowNode>,
    pub edges: Vec<WorkflowEdge>,
    #[serde(default)]
    pub metadata: WorkflowMetadata,
    /// Maximum wall-clock time for the entire workflow execution.
    /// `None` = no limit (backward-compatible default).
    /// The executor clamps values to [10, 86400] seconds.
    #[serde(default)]
    pub max_duration_secs: Option<u64>,
    /// Desktop-only opt-out of both `commands/workflow.rs::run_workflow`'s
    /// `SERVER_MAX_DURATION_SECS` backstop and any explicit `max_duration_secs`
    /// on this workflow — when true, `WorkflowExecutor::run` applies no timeout
    /// at all. Must only ever be read there — never by `scheduler/mod.rs` or
    /// `scheduler/runner.rs`, or the always-on-job exemption established for
    /// that backstop breaks.
    /// Default: false — zero behavior change for existing saved workflows.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(description = "Only takes effect on a manual run started from the desktop app; scheduled and background runs ignore it. When true, the run ignores both the server duration ceiling and max_duration_secs."))]
    pub unlimited_duration: bool,
    /// When true, independent branches run concurrently via the parallel executor.
    /// Default: false — existing workflows are unaffected (sequential-safe default).
    /// Enabling this for workflows with ordered side-effects (Stripe → Slack → Email)
    /// may cause non-deterministic execution order; opt in only where branches are
    /// truly independent.
    #[serde(default)]
    pub parallel_execution: bool,
    /// Maximum concurrent node tasks when `parallel_execution` is true.
    /// The engine does not read this field: a host passes it to the executor,
    /// which clamps it to the semaphore's valid range. `None` = executor
    /// default (8). Reduce if hitting external rate limits.
    #[serde(default)]
    pub max_concurrent_nodes: Option<usize>,
    /// Workflow-scoped feature settings (currently: Chat panel toggles).
    /// Missing in older saved workflows — defaults apply per-field, see
    /// [`WorkflowSettings`].
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(description = "Workflow-scoped feature settings. Currently only the Chat panel toggles. Omitted fields use their defaults."))]
    pub settings: WorkflowSettings,
    /// Sticky notes and group frames drawn on the canvas. The executor ignores them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
}

impl Workflow {
    #[allow(dead_code)]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema_version: CURRENT_VERSION.to_string(),
            id: id.into(),
            name: name.into(),
            description: String::new(),
            nodes: vec![],
            edges: vec![],
            metadata: WorkflowMetadata::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: false,
            max_concurrent_nodes: None,
            settings: WorkflowSettings::default(),
            annotations: vec![],
        }
    }

    /// Parse a workflow from JSON, applying any pending schema migrations first.
    ///
    /// The raw JSON is parsed into a `serde_json::Value`, then
    /// [`crate::migration::MigrationEngine`] upgrades the data to the current
    /// schema version in-place, then the result is deserialized into `Workflow`.
    ///
    /// For current-version workflows (`schema_version == "1.0"`) this is a
    /// transparent no-op — no extra cost beyond the normal deserialization.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let mut raw: serde_json::Value = serde_json::from_str(json)
            .map_err(|e| format!("JSON parse error: {}", e))?;
        crate::migration::MigrationEngine::new()
            .apply(&mut raw)
            .map_err(|e| format!("Schema migration error: {}", e))?;
        let mut wf: Workflow = serde_json::from_value(raw)
            .map_err(|e| format!("Workflow deserialization error: {}", e))?;
        wf.limit_annotations();
        Ok(wf)
    }

    /// Cuts annotations to the documented caps. A save never fails over a note,
    /// so oversized input is trimmed instead of rejected.
    fn limit_annotations(&mut self) {
        self.annotations.truncate(MAX_ANNOTATIONS);
        for a in &mut self.annotations {
            if let Some(t) = a.text.as_mut() { truncate_chars(t, MAX_ANNOTATION_TEXT); }
            if let Some(t) = a.title.as_mut() { truncate_chars(t, MAX_ANNOTATION_TITLE); }
        }
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn node(&self, id: &str) -> Option<&WorkflowNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

// ── Runtime models (not stored in JSON) ──────────────────────────────────────

/// The fully resolved input passed to [`crate::node::Node::execute`].
///
/// Built by the executor immediately before calling `execute()`. The `input` field
/// contains the node's config values with all `{{...}}` expressions evaluated and
/// credential values already substituted — the node sees plaintext secrets directly.
#[derive(Clone)]
pub struct NodeInput {
    pub node_id: String,
    pub workflow_id: String,
    pub execution_id: String,
    /// Merged config + resolved credential values.
    pub input: Value,
    /// Resolved credential values, keyed by the same config field name they're
    /// merged into `input` under. A clean, structured path to the same secrets
    /// `input` already carries — plugins may read either; this does not replace
    /// the merge.
    pub resolved_credentials: HashMap<String, SecretString>,
    pub context: ExecutionContext,
    /// `Some` when the run carries a cancellation token; resolves when the run is
    /// cancelled.
    pub cancel_token: Option<CancellationToken>,
}

impl std::fmt::Debug for NodeInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeInput")
            .field("node_id", &self.node_id)
            .field("workflow_id", &self.workflow_id)
            .field("execution_id", &self.execution_id)
            .field("input", &"<redacted>")
            .field("resolved_credentials", &format_args!("<{} redacted>", self.resolved_credentials.len()))
            .field("cancel_token", &self.cancel_token)
            .finish_non_exhaustive()
    }
}

/// Read-only snapshot of workflow execution state at the moment a node is about to run.
///
/// Passed inside [`NodeInput`]. Nodes use this to read outputs from upstream nodes
/// (via `node_outputs`) and workflow-level variables (via `variables`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionContext {
    pub variables: HashMap<String, Value>,
    /// Arc-wrapped so snapshot() in the executor is O(1) (refcount bump only).
    /// Serializes identically to HashMap<String, Value> — no wire-format change.
    pub node_outputs: Arc<HashMap<String, Value>>,
    pub metadata: HashMap<String, Value>,
    /// Node ids in completion order. A node that completes more than once in a
    /// single execution (a loop body node, once per iteration) moves to the end
    /// on each completion rather than appending a duplicate — `.last()` always
    /// names the most recently completed node, and length stays bounded by the
    /// workflow's unique node count regardless of loop iteration count. See
    /// `ExecutionState::mark_succeeded` in `context.rs` for the mutation.
    /// `#[serde(default)]` so a pre-existing serialized context with no such key
    /// still deserializes — additive field, no wire-format break.
    #[serde(default)]
    pub execution_order: Arc<Vec<String>>,
}

impl Default for ExecutionContext {
    fn default() -> Self {
        Self {
            variables:       HashMap::new(),
            node_outputs:    Arc::new(HashMap::new()),
            metadata:        HashMap::new(),
            execution_order: Arc::new(Vec::new()),
        }
    }
}

/// The result returned by [`crate::node::Node::execute`].
///
/// Use the constructors ([`NodeOutput::success`], [`NodeOutput::failure`], etc.)
/// rather than constructing this struct directly. When `success` is `true`, the
/// `output` value is stored in the execution context and made available to downstream
/// nodes via `{{$nodes.node_id.field}}` expressions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeOutput {
    pub success: bool,
    pub output: Option<Value>,
    pub error: Option<crate::error::NodeError>,
    #[serde(default)]
    pub logs: Vec<String>,
}

impl NodeOutput {
    pub fn success(output: Value) -> Self {
        Self { success: true, output: Some(output), error: None, logs: vec![] }
    }
    /// Construct a success result and attach additional log lines to the run history.
    ///
    /// Use instead of [`NodeOutput::success`] when the node has diagnostic output
    /// worth preserving on the happy path (HTTP response headers, row counts, etc.).
    pub fn success_with_logs(output: Value, logs: Vec<String>) -> Self {
        Self { success: true, output: Some(output), error: None, logs }
    }
    pub fn failure(error: crate::error::NodeError) -> Self {
        Self { success: false, output: None, error: Some(error), logs: vec![] }
    }
    /// Construct a failure result and attach additional log lines to the run history.
    ///
    /// Use instead of [`NodeOutput::failure`] when the node captured stderr or other
    /// diagnostics before the error occurred.
    pub fn failure_with_logs(error: crate::error::NodeError, logs: Vec<String>) -> Self {
        Self { success: false, output: None, error: Some(error), logs }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod settings_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_settings_key_uses_defaults() {
        let raw = json!({ "id": "wf-1", "name": "Test", "nodes": [], "edges": [] });
        let wf: Workflow = serde_json::from_value(raw).expect("must deserialize without a settings key");
        assert!(!wf.settings.chat.allow_attachments);
        assert!(wf.settings.chat.allow_image_responses);
        assert_eq!(wf.settings.chat.max_message_length, 2000);
        assert!(wf.settings.chat.session_persistence);
        assert!(wf.settings.chat.show_branding);
    }

    #[test]
    fn partial_chat_settings_fills_remaining_defaults() {
        let raw = json!({
            "id": "wf-1", "name": "Test", "nodes": [], "edges": [],
            "settings": { "chat": { "show_branding": false, "max_message_length": 500 } }
        });
        let wf: Workflow = serde_json::from_value(raw).expect("must deserialize with a partial chat settings object");
        assert!(!wf.settings.chat.show_branding, "explicit field must be respected");
        assert_eq!(wf.settings.chat.max_message_length, 500, "explicit field must be respected");
        assert!(wf.settings.chat.allow_image_responses, "omitted field must fall back to default");
        assert!(wf.settings.chat.session_persistence, "omitted field must fall back to default");
        assert!(!wf.settings.chat.allow_attachments, "omitted field must fall back to default");
    }

    #[test]
    fn settings_round_trip_through_serialization() {
        let mut wf = Workflow::new("wf-2", "RoundTrip");
        wf.settings.chat.allow_attachments  = true;
        wf.settings.chat.max_message_length = 750;
        wf.settings.chat.show_branding      = false;

        let json_str = serde_json::to_string(&wf).expect("serialize must succeed");
        let back: Workflow = serde_json::from_str(&json_str).expect("deserialize must succeed");

        assert!(back.settings.chat.allow_attachments);
        assert_eq!(back.settings.chat.max_message_length, 750);
        assert!(!back.settings.chat.show_branding);
        // Untouched fields must still carry their defaults through the round trip.
        assert!(back.settings.chat.allow_image_responses);
        assert!(back.settings.chat.session_persistence);
    }

    #[test]
    fn annotations_round_trip_and_are_omitted_when_empty() {
        let json_str = r#"{"schema_version":"1.0","id":"wf-4","name":"N","nodes":[],"edges":[],
            "annotations":[{"id":"a1","x":10.0,"y":20.0,"w":300.0,"text":"**hi**","color":"blue","size":"xl"},
                           {"id":"a2","kind":"frame","x":0.0,"y":0.0,"w":400.0,"h":250.0,"title":"Fetch"}]}"#;
        let wf = Workflow::from_json(json_str).expect("workflow with annotations must load");
        assert_eq!(wf.annotations.len(), 2);
        assert_eq!(wf.annotations[0].kind, "note");
        assert_eq!(wf.annotations[0].h, None);
        assert_eq!(wf.annotations[0].size.as_deref(), Some("xl"));
        assert_eq!(wf.annotations[1].size, None);
        assert_eq!(wf.annotations[1].kind, "frame");

        let saved = serde_json::to_string(&wf).unwrap();
        assert!(saved.contains("\"annotations\""));
        let back: Workflow = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.annotations[1].h, Some(250.0));
        assert_eq!(back.annotations[1].title.as_deref(), Some("Fetch"));
        assert_eq!(back.annotations[0].size.as_deref(), Some("xl"));
        assert!(!serde_json::to_string(&back.annotations[1]).unwrap().contains("size"));

        let bare = Workflow::from_json(r#"{"schema_version":"1.0","id":"wf-5","name":"B","nodes":[],"edges":[]}"#).unwrap();
        assert!(!serde_json::to_string(&bare).unwrap().contains("annotations"));
    }

    #[test]
    fn annotation_caps_trim_instead_of_rejecting() {
        let many: Vec<String> = (0..MAX_ANNOTATIONS + 5)
            .map(|i| format!(r#"{{"id":"a{i}","x":0,"y":0,"text":"{}","title":"{}"}}"#, "é".repeat(MAX_ANNOTATION_TEXT + 1), "t".repeat(MAX_ANNOTATION_TITLE + 1)))
            .collect();
        let json_str = format!(r#"{{"schema_version":"1.0","id":"wf-6","name":"C","nodes":[],"edges":[],"annotations":[{}]}}"#, many.join(","));
        let wf = Workflow::from_json(&json_str).expect("oversized annotations must still load");
        assert_eq!(wf.annotations.len(), MAX_ANNOTATIONS);
        assert_eq!(wf.annotations[0].text.as_ref().unwrap().chars().count(), MAX_ANNOTATION_TEXT);
        assert_eq!(wf.annotations[0].title.as_ref().unwrap().chars().count(), MAX_ANNOTATION_TITLE);
    }

    #[test]
    fn from_json_without_settings_key_succeeds_via_migration_path() {
        // Exercises the real load path (Workflow::from_json -> MigrationEngine::apply
        // -> serde) rather than serde_json::from_value directly, confirming the
        // migration no-op path doesn't choke on a key it doesn't know about.
        let json_str = r#"{"schema_version":"1.0","id":"wf-3","name":"Old","nodes":[],"edges":[]}"#;
        let wf = Workflow::from_json(json_str).expect("must load a workflow file saved before the settings key existed");
        assert_eq!(wf.settings.chat.max_message_length, 2000);
        assert!(wf.settings.chat.show_branding);
    }
}
