//! Per-execution mutable state, shared across async node tasks.
//!
//! [`ExecutionState`] holds everything that changes during a single workflow run:
//! node outputs, node statuses, accumulated log entries, and workflow variables.
//!
//! [`SharedExecutionState`] wraps `ExecutionState` in `Arc<RwLock<...>>` so the executor
//! and event-emitting tasks can access it concurrently without data races.
//!
//! # `#[allow(dead_code)]` items
//!
//! Several items in this module are marked `#[allow(dead_code)]` intentionally:
//! `NodeStatus`, `ExecutionState`, and the helper methods `get_node_output`,
//! `node_succeeded`, `node_status`. These are part of the public inspection API used
//! by tooling and tests — zero direct call sites in the executor is correct.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::model::{ExecutionContext, NodeOutput};

/// Log entries one run keeps. A 10,000-iteration loop with a handful of body
/// nodes stays well under it; the cap stops a runaway node from growing the
/// run's memory and its stored result without bound.
const MAX_LOG_ENTRIES: usize = 100_000;

/// Longest single log message kept, in bytes.
const MAX_LOG_MESSAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)]
pub enum NodeStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeExecution {
    pub node_id: String,
    pub status: NodeStatus,
    pub attempts: u32,
    pub output: Option<NodeOutput>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionLogEntry {
    pub timestamp: DateTime<Utc>,
    pub node_id: Option<String>,
    pub level: LogLevel,
    pub message: String,
    /// Machine-readable error code of the failed node (`NodeError.code`). Set only on node-failure entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Shortest secret the redactor masks. Shorter values would also mask ordinary words.
const MIN_REDACTED_SECRET_LEN: usize = 4;
/// Shortest encoded form (percent-encoded or base64) the redactor masks. A base64 run of
/// a short secret is only a few characters and would match unrelated text.
const MIN_REDACTED_FORM_LEN: usize = 8;
const REDACTION_MASK: &str = "[redacted]";

/// Secret values known to one run, masked out of everything the run reports,
/// including object keys. Numbers are never masked. Each secret is masked as
/// typed and in the encoded forms a node is likely to write it in:
/// percent-encoded (URL password or query value) and base64 (any alignment,
/// standard or URL-safe alphabet). The characters at the two ends of a base64
/// run that also encode neighbouring bytes are not masked.
#[derive(Default)]
pub struct SecretRedactor {
    secrets: Vec<Zeroizing<String>>,
}

impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretRedactor({} values)", self.secrets.len())
    }
}

fn percent_encoded_forms(secret: &str) -> Vec<String> {
    let mut forms =
        vec![url::form_urlencoded::byte_serialize(secret.as_bytes()).collect::<String>()];
    if let Ok(mut u) = url::Url::parse("http://u@h/") {
        if u.set_password(Some(secret)).is_ok() {
            forms.extend(u.password().map(str::to_owned));
        }
    }
    forms
}

fn base64_forms(secret: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for lead in 0..3usize {
        let mut bytes = Zeroizing::new(Vec::with_capacity(lead + secret.len()));
        bytes.resize(lead, 0u8);
        bytes.extend_from_slice(secret.as_bytes());
        let encoded = Zeroizing::new(STANDARD.encode(bytes.as_slice()));
        let start = if lead == 0 { 0 } else { 4 };
        let end = bytes.len() / 3 * 4;
        if end > start {
            let run = &encoded[start..end];
            forms.push(run.to_string());
            forms.push(run.replace('+', "-").replace('/', "_"));
        }
    }
    forms
}

impl SecretRedactor {
    /// Remembers `secret` and its encoded forms. Values under the minimum length
    /// are ignored. Longer values sort first so a secret that contains another is
    /// masked whole.
    pub fn register(&mut self, secret: &str) {
        if secret.len() < MIN_REDACTED_SECRET_LEN {
            return;
        }
        self.add(secret.to_string(), MIN_REDACTED_SECRET_LEN);
        for form in percent_encoded_forms(secret).into_iter().chain(base64_forms(secret)) {
            self.add(form, MIN_REDACTED_FORM_LEN);
        }
    }

    fn add(&mut self, text: String, min_len: usize) {
        if text.len() < min_len || self.secrets.iter().any(|s| s.as_str() == text) {
            return;
        }
        self.secrets.push(Zeroizing::new(text));
        self.secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }

    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    pub fn redact_str<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for secret in &self.secrets {
            if out.contains(secret.as_str()) {
                let masked = out.replace(secret.as_str(), REDACTION_MASK);
                out = Cow::Owned(masked);
            }
        }
        out
    }

    /// Masks secrets inside the keys of `map`. Keys that collide after masking
    /// get a numeric suffix so no value is lost.
    fn redact_keys(&self, map: &mut serde_json::Map<String, Value>) {
        if !map.keys().any(|k| matches!(self.redact_str(k), Cow::Owned(_))) {
            return;
        }
        let old = std::mem::take(map);
        for (key, value) in old {
            let base = self.redact_str(&key).into_owned();
            let mut name = base.clone();
            let mut n = 2usize;
            while map.contains_key(&name) {
                name = format!("{base}#{n}");
                n += 1;
            }
            map.insert(name, value);
        }
    }

    pub fn redact_value(&self, value: &mut Value) {
        let mut stack: Vec<&mut Value> = vec![value];
        while let Some(current) = stack.pop() {
            match current {
                Value::String(s) => {
                    let masked = match self.redact_str(s) {
                        Cow::Owned(m) => Some(m),
                        Cow::Borrowed(_) => None,
                    };
                    if let Some(m) = masked {
                        *s = m;
                    }
                }
                Value::Array(items) => stack.extend(items.iter_mut()),
                Value::Object(map) => {
                    self.redact_keys(map);
                    stack.extend(map.values_mut());
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct ExecutionState {
    pub execution_id: String,
    pub workflow_id: String,
    pub started_at: DateTime<Utc>,
    node_outputs: HashMap<String, Value>,
    node_outputs_snapshot: Arc<HashMap<String, Value>>,
    node_statuses: HashMap<String, NodeExecution>,
    pub variables: HashMap<String, Value>,
    loop_state: HashMap<String, Value>,
    loop_results: HashMap<String, Vec<Value>>,
    pub logs: Vec<ExecutionLogEntry>,
    execution_order: Vec<String>,
    redactor: SecretRedactor,
}

impl ExecutionState {
    pub fn new(workflow_id: impl Into<String>, variables: HashMap<String, Value>) -> Self {
        Self {
            execution_id: Uuid::new_v4().to_string(),
            workflow_id: workflow_id.into(),
            started_at: Utc::now(),
            node_outputs: HashMap::new(),
            node_outputs_snapshot: Arc::new(HashMap::new()),
            node_statuses: HashMap::new(),
            variables,
            loop_state: HashMap::new(),
            loop_results: HashMap::new(),
            logs: Vec::new(),
            execution_order: Vec::new(),
            redactor: SecretRedactor::default(),
        }
    }

    pub fn register_secret(&mut self, secret: &str) {
        self.redactor.register(secret);
    }

    pub fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }

    pub fn mark_running(&mut self, node_id: &str) {
        self.node_statuses.insert(node_id.to_string(), NodeExecution {
            node_id: node_id.to_string(),
            status: NodeStatus::Running,
            attempts: 0,
            output: None,
            started_at: Some(Utc::now()),
            finished_at: None,
        });
        self.log(None, LogLevel::Info, format!("Node '{}' started", node_id));
    }

    pub fn mark_succeeded(&mut self, node_id: &str, output: NodeOutput) {
        let value = output.output.clone().unwrap_or(serde_json::Value::Null);
        self.node_outputs.insert(node_id.to_string(), value);
        // Rebuild the cached snapshot here (the one place node_outputs
        // mutates), not in snapshot() itself — see node_outputs_snapshot's
        // doc comment above.
        self.node_outputs_snapshot = Arc::new(self.node_outputs.clone());
        // Move-to-end, not append: a loop body node calls mark_succeeded once per
        // iteration (see executor/loop_executor.rs:337), not once per execution —
        // an unconditional push would grow execution_order without bound across
        // iterations and reproduce the exact O(k·n²) snapshot-clone cost the
        // loop_results field above was specifically designed to avoid. Removing
        // any prior entry before re-pushing keeps length bounded by unique node
        // count and keeps `.last()` correctly naming the most recently completed
        // node, including across loop iterations.
        if let Some(pos) = self.execution_order.iter().position(|id| id == node_id) {
            self.execution_order.remove(pos);
        }
        self.execution_order.push(node_id.to_string());
        if let Some(r) = self.node_statuses.get_mut(node_id) {
            r.status = NodeStatus::Succeeded;
            r.output = Some(output);
            r.finished_at = Some(Utc::now());
        }
        self.log(None, LogLevel::Info, format!("Node '{}' succeeded", node_id));
    }

    pub fn mark_failed(&mut self, node_id: &str, output: NodeOutput, attempts: u32) {
        if let Some(r) = self.node_statuses.get_mut(node_id) {
            r.status = NodeStatus::Failed;
            r.output = Some(output.clone());
            r.finished_at = Some(Utc::now());
            r.attempts = attempts;
        }
        let msg = output.error.as_ref().map(|e| e.message.clone()).unwrap_or_default();
        let code = output.error.as_ref().map(|e| e.code.clone());
        self.log_coded(None, LogLevel::Error, format!("Node '{}' failed: {}", node_id, msg), code);
    }

    pub fn mark_skipped(&mut self, node_id: &str) {
        self.node_statuses.insert(node_id.to_string(), NodeExecution {
            node_id: node_id.to_string(),
            status: NodeStatus::Skipped,
            attempts: 0,
            output: None,
            started_at: None,
            finished_at: None,
        });
        self.log(None, LogLevel::Info, format!("Node '{}' skipped", node_id));
    }

    #[allow(dead_code)]
    pub fn get_node_output(&self, node_id: &str) -> Option<Value> {
        self.node_outputs.get(node_id).cloned()
    }

    #[allow(dead_code)]
    pub fn node_succeeded(&self, node_id: &str) -> bool {
        self.node_statuses.get(node_id)
            .map(|r| r.status == NodeStatus::Succeeded)
            .unwrap_or(false)
    }

    #[allow(dead_code)]
    pub fn node_status(&self, node_id: &str) -> Option<&NodeStatus> {
        self.node_statuses.get(node_id).map(|r| &r.status)
    }

    pub fn set_variable(&mut self, key: impl Into<String>, value: Value) {
        self.variables.insert(key.into(), value);
    }

    /// Write a loop-internal variable (e.g. `__loop_{id}_index`).
    /// These keys are stored in a private map and exposed only through
    /// `snapshot().metadata`, not through `snapshot().variables`, so
    /// user-defined variables cannot collide with loop state.
    pub fn set_loop_var(&mut self, key: impl Into<String>, value: Value) {
        self.loop_state.insert(key.into(), value);
    }

    /// Append one body-node result for the given loop node.
    /// Stored in a dedicated Vec outside loop_state so it is never included in
    /// snapshot().metadata — avoiding the O(k·n²) clone cost that results from
    /// snapshot() deep-cloning loop_state on every node execution in every iteration.
    pub fn push_loop_result(&mut self, loop_id: &str, val: Value) {
        self.loop_results.entry(loop_id.to_string()).or_default().push(val);
    }

    /// Consume and return all accumulated body results for a loop node.
    /// Called once by the executor on the "done" iteration to build all_results.
    pub fn take_loop_results(&mut self, loop_id: &str) -> Vec<Value> {
        self.loop_results.remove(loop_id).unwrap_or_default()
    }

    pub fn log(&mut self, node_id: Option<&str>, level: LogLevel, message: String) {
        self.log_coded(node_id, level, message, None);
    }

    pub fn log_coded(&mut self, node_id: Option<&str>, level: LogLevel, mut message: String, code: Option<String>) {
        let (level, node_id, message, code) = match self.logs.len().cmp(&MAX_LOG_ENTRIES) {
            std::cmp::Ordering::Less => {
                if message.len() > MAX_LOG_MESSAGE_BYTES {
                    let mut cut = MAX_LOG_MESSAGE_BYTES;
                    while !message.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    message.truncate(cut);
                    message.push('…');
                }
                (level, node_id, message, code)
            }
            std::cmp::Ordering::Equal => (
                LogLevel::Warn,
                None,
                format!("Run log limit of {MAX_LOG_ENTRIES} entries reached; later entries are not kept"),
                None,
            ),
            std::cmp::Ordering::Greater => return,
        };
        self.logs.push(ExecutionLogEntry {
            timestamp: Utc::now(),
            node_id: node_id.map(|s| s.to_string()),
            level,
            message,
            code,
        });
    }

    pub fn snapshot(&self) -> ExecutionContext {
        let mut meta = HashMap::new();
        meta.insert("execution_id".to_string(), Value::String(self.execution_id.clone()));
        meta.insert("workflow_id".to_string(), Value::String(self.workflow_id.clone()));
        // Expose loop-internal state through metadata so loop_node.rs can read
        // the iteration index without it appearing in `variables`.
        for (k, v) in &self.loop_state {
            meta.insert(k.clone(), v.clone());
        }
        ExecutionContext {
            variables: self.variables.clone(),
            // O(1) Arc clone — node_outputs_snapshot is rebuilt in mark_succeeded,
            // not here. See that field's doc comment.
            node_outputs: self.node_outputs_snapshot.clone(),
            metadata: meta,
            execution_order: Arc::new(self.execution_order.clone()),
        }
    }
}

/// Variable names starting with this prefix belong to the engine. A node cannot write them.
const RESERVED_VARIABLE_PREFIX: &str = "__aerini_";

/// The `(key, value)` a node asks the executor to store as a run variable, read
/// from the `_variable_key` and `_variable_value` fields of its output. `None`
/// when the key is missing or blank after trimming, starts with the engine's
/// reserved prefix, or there is no value.
pub(crate) fn variable_write(output: &Value) -> Option<(String, Value)> {
    let key = output["_variable_key"].as_str()?.trim();
    if key.is_empty() || key.starts_with(RESERVED_VARIABLE_PREFIX) {
        return None;
    }
    Some((key.to_string(), output.get("_variable_value")?.clone()))
}

pub type SharedExecutionState = Arc<RwLock<ExecutionState>>;

pub fn new_shared_state(
    workflow_id: impl Into<String>,
    variables: HashMap<String, Value>,
) -> SharedExecutionState {
    Arc::new(RwLock::new(ExecutionState::new(workflow_id, variables)))
}

#[cfg(test)]
mod variable_write_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn variable_write_reads_trimmed_key_and_requires_a_value() {
        assert_eq!(
            variable_write(&json!({ "_variable_key": " k ", "_variable_value": 7 })),
            Some(("k".to_string(), json!(7)))
        );
        assert_eq!(variable_write(&json!({ "_variable_key": "k", "_variable_value": null })), Some(("k".to_string(), json!(null))));
        assert_eq!(variable_write(&json!({ "_variable_key": "  ", "_variable_value": 1 })), None);
        assert_eq!(variable_write(&json!({ "_variable_key": "k" })), None);
        assert_eq!(variable_write(&json!({ "key": "k", "value": 1 })), None);
        assert_eq!(variable_write(&Value::Null), None);
    }

    #[test]
    fn variable_write_refuses_engine_reserved_names() {
        for key in ["__aerini_preset_node_outputs", "__aerini_replay_node_output", " __aerini_x"] {
            assert_eq!(variable_write(&json!({ "_variable_key": key, "_variable_value": 1 })), None, "{key}");
        }
        assert_eq!(
            variable_write(&json!({ "_variable_key": "__aerini", "_variable_value": 1 })),
            Some(("__aerini".to_string(), json!(1)))
        );
    }
}

#[cfg(test)]
mod redactor_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_secrets_in_nested_values_and_leaves_values_under_the_minimum() {
        let mut r = SecretRedactor::default();
        r.register("xyz");
        r.register("abcdefgh");
        r.register("abcdefgh-longer");
        let mut v = json!({ "a": ["x abcdefgh y"], "b": { "c": "xyz abcdefgh-longer" }, "n": 7 });
        r.redact_value(&mut v);
        assert_eq!(v, json!({ "a": ["x [redacted] y"], "b": { "c": "xyz [redacted]" }, "n": 7 }));
    }

    #[test]
    fn short_secrets_and_object_keys_are_masked() {
        let mut r = SecretRedactor::default();
        r.register("pw12");
        r.register("key-secret-1");
        r.register("key-secret-2");
        let mut v = json!({ "key-secret-1": "a", "key-secret-2": "b", "x": "my pw12!", "nested": { "key-secret-1": [1] } });
        r.redact_value(&mut v);
        assert_eq!(v["x"], json!("my [redacted]!"));
        assert_eq!(v["[redacted]"], json!("a"));
        assert_eq!(v["[redacted]#2"], json!("b"));
        assert_eq!(v["nested"], json!({ "[redacted]": [1] }));
        assert!(!v.to_string().contains("key-secret"));
    }

    #[test]
    fn encoded_forms_of_a_short_secret_are_not_masked() {
        let mut r = SecretRedactor::default();
        r.register("pw12");
        let text = STANDARD.encode("pw12");
        assert_eq!(r.redact_str(&text), text.as_str());
    }

    #[test]
    fn encoded_forms_of_a_secret_are_masked_in_urls_and_at_every_base64_alignment() {
        let secret = "p@ss w0rd/42+x";
        let mut r = SecretRedactor::default();
        r.register(secret);

        let form = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect::<String>();
        let masked = r.redact_str(&format!("q={form}&x=1")).into_owned();
        assert!(!masked.contains(&form), "{masked}");

        let mut u = url::Url::parse("postgres://user@host/db").unwrap();
        u.set_password(Some(secret)).unwrap();
        let masked = r.redact_str(u.as_str()).into_owned();
        assert!(!masked.contains(u.password().unwrap()), "{masked}");

        for prefix in ["", "u:", "us:", "usr:"] {
            for engine in [STANDARD, base64::engine::general_purpose::URL_SAFE] {
                let text = engine.encode(format!("{prefix}{secret}:tail"));
                let masked = r.redact_str(&text).into_owned();
                assert!(masked.contains(REDACTION_MASK), "prefix {prefix:?}: {text} -> {masked}");
            }
        }
    }
}

#[cfg(test)]
mod execution_order_tests {
    use super::*;
    use crate::model::NodeOutput;
    use serde_json::json;

    #[test]
    fn records_completion_order_for_distinct_nodes() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!(1)));
        s.mark_succeeded("b", NodeOutput::success(json!(2)));
        s.mark_succeeded("c", NodeOutput::success(json!(3)));
        assert_eq!(s.execution_order, vec!["a", "b", "c"]);
    }

    #[test]
    fn snapshot_exposes_execution_order() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!(1)));
        s.mark_succeeded("b", NodeOutput::success(json!(2)));
        let ctx = s.snapshot();
        assert_eq!(*ctx.execution_order, vec!["a".to_string(), "b".to_string()]);
    }

    /// Loop-body node re-completing across iterations must move to the end,
    /// not append a duplicate — this is the exact call pattern
    /// executor/loop_executor.rs:337 produces (one mark_succeeded per iteration
    /// for the same body_id).
    #[test]
    fn reexecuting_node_moves_to_end_not_duplicated() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!(1)));
        s.mark_succeeded("body", NodeOutput::success(json!("iter0")));
        s.mark_succeeded("z", NodeOutput::success(json!(9)));
        s.mark_succeeded("body", NodeOutput::success(json!("iter1")));
        assert_eq!(s.execution_order, vec!["a", "z", "body"]);
        assert_eq!(s.execution_order.len(), 3);
    }

    /// Bounded-growth guarantee: an n-iteration loop body must not grow
    /// execution_order past the unique node count, regardless of n.
    #[test]
    fn many_reexecutions_of_same_node_stay_bounded() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        for i in 0..500 {
            s.mark_succeeded("body", NodeOutput::success(json!(i)));
        }
        assert_eq!(s.execution_order.len(), 1);
        assert_eq!(s.execution_order, vec!["body"]);
    }

    #[test]
    fn last_reflects_most_recently_completed_node_across_reexecution() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("output_node", NodeOutput::success(json!("first")));
        s.mark_succeeded("body", NodeOutput::success(json!("iter0")));
        s.mark_succeeded("body", NodeOutput::success(json!("iter1")));
        assert_eq!(s.execution_order.last().map(String::as_str), Some("body"));
    }

    // ── node_outputs snapshot caching ─────────────

    #[test]
    fn repeated_snapshot_calls_reuse_same_arc_when_unmutated() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!(1)));
        let first = s.snapshot().node_outputs;
        let second = s.snapshot().node_outputs;
        assert!(
            Arc::ptr_eq(&first, &second),
            "snapshot() must reuse the cached Arc when node_outputs hasn't changed"
        );
    }

    #[test]
    fn snapshot_arc_changes_after_mark_succeeded() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!(1)));
        let before = s.snapshot().node_outputs;
        s.mark_succeeded("b", NodeOutput::success(json!(2)));
        let after = s.snapshot().node_outputs;
        assert!(
            !Arc::ptr_eq(&before, &after),
            "snapshot() must rebuild the cached Arc once node_outputs changes"
        );
        assert_eq!(after.len(), 2);
        assert_eq!(before.len(), 1);
    }

    #[test]
    fn snapshot_node_outputs_content_matches_mark_succeeded_calls() {
        let mut s = ExecutionState::new("wf", HashMap::new());
        s.mark_succeeded("a", NodeOutput::success(json!({"x": 1})));
        s.mark_succeeded("b", NodeOutput::success(json!({"y": 2})));
        let ctx = s.snapshot();
        assert_eq!(ctx.node_outputs.get("a"), Some(&json!({"x": 1})));
        assert_eq!(ctx.node_outputs.get("b"), Some(&json!({"y": 2})));
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn run_log_stops_at_the_entry_limit_with_one_notice() {
        let mut state = ExecutionState::new("wf", HashMap::new());
        for i in 0..MAX_LOG_ENTRIES + 5 {
            state.log(None, LogLevel::Info, format!("entry {i}"));
        }
        assert_eq!(state.logs.len(), MAX_LOG_ENTRIES + 1);
        assert_eq!(state.logs[MAX_LOG_ENTRIES - 1].message, format!("entry {}", MAX_LOG_ENTRIES - 1));
        assert!(matches!(state.logs[MAX_LOG_ENTRIES].level, LogLevel::Warn));
    }

    #[test]
    fn long_log_message_is_cut_on_a_character_boundary() {
        let mut state = ExecutionState::new("wf", HashMap::new());
        state.log(Some("n"), LogLevel::Error, "é".repeat(MAX_LOG_MESSAGE_BYTES));
        state.log(None, LogLevel::Info, "short".to_string());
        let kept = &state.logs[0].message;
        assert!(kept.len() <= MAX_LOG_MESSAGE_BYTES + '…'.len_utf8());
        assert!(kept.ends_with('…') && kept.starts_with('é'));
        assert_eq!(state.logs[1].message, "short");
    }

    #[test]
    fn failed_node_log_entry_carries_the_error_code() {
        let mut state = ExecutionState::new("wf", HashMap::new());
        let failure = crate::model::NodeOutput::failure(crate::error::NodeError::unrecoverable("MISSING_KEY", "key field is required"));
        state.mark_failed("n1", failure, 1);
        state.log(None, LogLevel::Info, "plain".to_string());
        assert_eq!(state.logs[0].code.as_deref(), Some("MISSING_KEY"));
        assert_eq!(state.logs[1].code, None);
        let plain = serde_json::to_value(&state.logs[1]).unwrap();
        assert!(plain.get("code").is_none());
    }
}
