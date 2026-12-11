//! Parallel execution path for [`super::WorkflowExecutor`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::context::{LogLevel, SharedExecutionState};
use crate::error::{EngineError, NodeError};
use crate::graph::ExecutionGraph;
use crate::model::{NodeOutput, Workflow};

use super::sequential::failed_result;
use super::{WorkflowExecutor, WorkflowResult};

// ── Panic isolation ───────────────────────────────────────────────────────────

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// Runs `work` and turns a panic inside it into `Err(message)`, so one faulty node
/// fails like any other node instead of unwinding through the run. The panic message
/// reaches the run log, which is redacted before it is returned.
pub(super) async fn catch_panic<F: std::future::Future>(work: F) -> Result<F::Output, String> {
    use std::task::Poll;
    let mut work = Box::pin(work);
    std::future::poll_fn(move |cx| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(Poll::Pending)    => Poll::Pending,
            Ok(Poll::Ready(out)) => Poll::Ready(Ok(out)),
            Err(payload)         => Poll::Ready(Err(panic_message(payload.as_ref()))),
        }
    })
    .await
}

pub(super) fn panic_failure(panic_msg: &str) -> NodeOutput {
    NodeOutput::failure(NodeError::unrecoverable(
        "NODE_PANIC",
        format!("Node panicked: {panic_msg}"),
    ))
}

// ── Parallel execution types ──────────────────────────────────────────────────

pub(super) enum NodeOutcome {
    Succeeded {
        output:         NodeOutput,
        taken_port:     String,
        variable:       Option<(String, Value)>,
    },
    Failed {
        output:   NodeOutput,
        attempts: u32,
        err_msg:  String,
    },
    LoopCompleted { output: NodeOutput },
    LoopFailed    { err_msg: String },
    SchemaFailed  { failure: NodeOutput, err_msg: String },
    Unregistered  { err_msg: String },
}

pub(super) struct NodeTaskResult {
    pub(super) node_id:         String,
    pub(super) outcome:         NodeOutcome,
    /// Body node IDs managed by a loop task. Empty for non-loop tasks.
    pub(super) loop_body_nodes: Vec<String>,
}

// ── Parallel executor ─────────────────────────────────────────────────────────

/// Records how nodes that were still running when the run stopped ended, so
/// their final status is reported instead of staying "running". Waits for every
/// one of them.
async fn settle_in_flight(
    join_set:    &mut tokio::task::JoinSet<NodeTaskResult>,
    executor:    &WorkflowExecutor,
    workflow_id: &str,
    state:       &SharedExecutionState,
) {
    while let Some(joined) = join_set.join_next().await {
        let Ok(task) = joined else { continue };
        let node_id = task.node_id;
        let succeeded = {
            let mut s = state.write().await;
            match task.outcome {
                NodeOutcome::Succeeded { output, .. } | NodeOutcome::LoopCompleted { output } => {
                    s.mark_succeeded(&node_id, output);
                    true
                }
                NodeOutcome::Failed { output, attempts, .. } => {
                    s.mark_failed(&node_id, output, attempts);
                    false
                }
                NodeOutcome::SchemaFailed { failure, .. } => {
                    s.mark_failed(&node_id, failure, 1);
                    false
                }
                NodeOutcome::Unregistered { err_msg } => {
                    s.mark_failed(
                        &node_id,
                        NodeOutput::failure(NodeError::unrecoverable("NODE_TYPE_NOT_REGISTERED", err_msg)),
                        1,
                    );
                    false
                }
                NodeOutcome::LoopFailed { err_msg } => {
                    s.mark_failed(
                        &node_id,
                        NodeOutput::failure(NodeError::unrecoverable("LOOP_ERROR", err_msg)),
                        1,
                    );
                    false
                }
            }
        };
        executor.emit_node_status(workflow_id, &node_id, if succeeded { "success" } else { "error" });
    }
}

/// Scheduling state used to decide whether a node may start.
///
/// A node starts once every predecessor is resolved: either completed, or
/// unreachable. A predecessor is unreachable when nothing can still activate it
/// (a branch that was not taken), so it must not block a node such as Merge that
/// waits on several branches. A branch that merely has not finished yet is not
/// unreachable: it, or one of its ancestors, is still active, running, owned by
/// a loop, or waiting on an unresolved predecessor.
struct Readiness<'a> {
    predecessors:    &'a HashMap<String, HashSet<String>>,
    // `on_failure` routes activate their target without a graph edge from the
    // failing node, so that node's own failure can still activate the target.
    failure_sources: &'a HashMap<String, Vec<String>>,
    active_nodes:    &'a HashSet<String>,
    in_flight:       &'a HashSet<String>,
    completed:       &'a HashSet<String>,
    loop_managed:    &'a HashSet<String>,
}

impl Readiness<'_> {
    /// `memo` caches the unreachable verdicts of one scheduling pass; it must
    /// not outlive a change to any of the sets above.
    fn is_ready(&self, node_id: &str, memo: &mut HashMap<String, bool>) -> bool {
        self.predecessors.get(node_id)
            .is_none_or(|preds| preds.iter().all(|p| self.is_resolved(p, memo)))
    }

    fn is_resolved(&self, node_id: &str, memo: &mut HashMap<String, bool>) -> bool {
        self.completed.contains(node_id) || self.is_unreachable(node_id, memo)
    }

    fn is_unreachable(&self, node_id: &str, memo: &mut HashMap<String, bool>) -> bool {
        if let Some(&known) = memo.get(node_id) {
            return known;
        }
        // A node with no wires into it is dead once nothing can route a failure
        // to it; only a node reached by `on_failure` alone can be in that state.
        let wires_resolved = match self.predecessors.get(node_id) {
            Some(preds) if !preds.is_empty() => preds.iter().all(|p| self.is_resolved(p, memo)),
            _ => self.failure_sources.contains_key(node_id),
        };
        let unreachable = !self.active_nodes.contains(node_id)
            && !self.in_flight.contains(node_id)
            && !self.loop_managed.contains(node_id)
            && wires_resolved
            && self.failure_sources.get(node_id)
                .is_none_or(|sources| sources.iter().all(|s| self.is_resolved(s, memo)));
        memo.insert(node_id.to_string(), unreachable);
        unreachable
    }
}

/// Parallel implementation of [`WorkflowExecutor::run_inner`].
///
/// Runs whenever `WorkflowExecutor.parallel_execution == true`.
/// Independent branches (nodes whose predecessors are all resolved, see
/// [`Readiness`]) are spawned concurrently as tokio tasks, bounded by
/// `max_concurrent_nodes`.
pub(super) async fn run_inner_parallel(
    executor:          Arc<WorkflowExecutor>,
    workflow:          Arc<Workflow>,
    state:             SharedExecutionState,
) -> Result<WorkflowResult, EngineError> {
    let graph = ExecutionGraph::build(&workflow)?;

    // Shared accumulator for non-strict schema validation warnings from parallel tasks.
    // Tasks push into this instead of the (unshareable) per-function Vec used in sequential mode.
    let validation_acc: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));

    // O(1) node lookup.
    let node_map: HashMap<&str, &crate::model::WorkflowNode> =
        workflow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // predecessor_map[N] = set of node IDs with edges pointing TO N.
    // A node is "ready" when every predecessor is resolved (see `Readiness`).
    let predecessor_map: HashMap<String, HashSet<String>> = workflow.nodes.iter()
        .map(|n| {
            let preds: HashSet<String> = graph.predecessors(&n.id).into_iter().collect();
            (n.id.clone(), preds)
        })
        .collect();

    // failure_sources[R] = nodes whose failure can route to R through an `on_failure` edge.
    let mut failure_sources: HashMap<String, Vec<String>> = HashMap::new();
    for edge in &workflow.edges {
        if let Some(target) = &edge.on_failure {
            failure_sources.entry(target.clone()).or_default().push(edge.from_node.clone());
        }
    }

    {
        let mut s = state.write().await;
        s.log(None, LogLevel::Info,
            format!("Workflow '{}' started (parallel mode)", workflow.name));
    }

    {
        let mut s = state.write().await;
        for entry_id in &graph.entry_nodes {
            if let Some(node_def) = node_map.get(entry_id.as_str()).copied() {
                let is_trigger_plugin = executor.registry.get(&node_def.node_type_id)
                    .map(|n| n.is_trigger_capable())
                    .unwrap_or(false);
                if !crate::validation::TRIGGER_NODE_TYPE_IDS.contains(&node_def.node_type_id.as_str()) && !is_trigger_plugin {
                    s.log(
                        Some(entry_id),
                        LogLevel::Warn,
                        format!(
                            "Node '{}' (type: '{}') has no incoming connections and will \
                             execute as an entry point. This is likely a disconnected node \
                             — connect it or remove it from the canvas.",
                            node_def.name, node_def.node_type_id
                        ),
                    );
                }
            }
        }
    }

    let semaphore = Arc::new(tokio::sync::Semaphore::new(
        executor.config.max_concurrent_nodes.clamp(1, tokio::sync::Semaphore::MAX_PERMITS),
    ));

    let mut active_nodes: HashSet<String> = graph.entry_nodes.iter().cloned().collect();
    let mut completed:    HashSet<String> = HashSet::new();
    let mut in_flight:    HashSet<String> = HashSet::new();
    // Nodes owned by a loop — never independently scheduled by the parallel executor.
    let mut loop_managed: HashSet<String> = HashSet::new();
    let mut join_set: tokio::task::JoinSet<NodeTaskResult> = tokio::task::JoinSet::new();
    // Message of the first failure that stops the run. Later failures do not replace it.
    let mut abort_error: Option<String> = None;

    loop {
        // Cancel check — highest priority; drains in-flight tasks and returns Err.
        // Runs before the abort check so a cancelled loop node is correctly
        // surfaced as ExecutionCancelled, not as a workflow failure.
        if executor.config.cancel_token.as_ref().map(|t| t.is_cancelled()).unwrap_or(false) {
            let pending: Vec<String> = active_nodes.iter()
                .filter(|id| !in_flight.contains(*id) && !completed.contains(*id) && !loop_managed.contains(*id))
                .cloned()
                .collect();
            {
                let mut s = state.write().await;
                for id in &pending { s.mark_skipped(id); }
            }
            for id in &pending {
                executor.emit_node_status(&workflow.id, id, "skipped");
            }
            settle_in_flight(&mut join_set, &executor, &workflow.id, &state).await;
            return Err(EngineError::ExecutionCancelled);
        }

        // ── 1. Disabled nodes: handle synchronously (no task spawn needed). ───
        let disabled_ready: Vec<String> = {
            let readiness = Readiness {
                predecessors:    &predecessor_map,
                failure_sources: &failure_sources,
                active_nodes:    &active_nodes,
                in_flight:       &in_flight,
                completed:       &completed,
                loop_managed:    &loop_managed,
            };
            let mut memo = HashMap::new();
            active_nodes.iter()
                .filter(|id| {
                    !in_flight.contains(*id)
                        && !completed.contains(*id)
                        && !loop_managed.contains(*id)
                        && node_map.get(id.as_str()).map(|n| n.disabled).unwrap_or(false)
                        && readiness.is_ready(id.as_str(), &mut memo)
                })
                .cloned()
                .collect()
        };

        for node_id in disabled_ready {
            let node_def = match node_map.get(node_id.as_str()).copied() {
                Some(n) => n,
                None    => { completed.insert(node_id); continue; }
            };
            {
                let mut s = state.write().await;
                s.log(Some(&node_id), LogLevel::Info,
                    format!("Node '{}' is disabled — skipped", node_def.name));
                s.mark_skipped(&node_id);
            }
            executor.emit_node_status(&workflow.id, &node_id, "skipped");
            let (_, drop_warn) = executor.activate_successors(
                &node_id, "output", &workflow, &mut active_nodes,
            );
            if let Some(msg) = drop_warn {
                if node_def.node_type_id != "output" {
                    let user_msg = msg.replacen(&node_id, &node_def.name, 1);
                    state.write().await.log(Some(&node_id), LogLevel::Error, user_msg);
                }
            }
            completed.insert(node_id);
        }

        // ── 2. Find ready executable nodes. ──────────────────────────────────
        let ready: Vec<String> = {
            let readiness = Readiness {
                predecessors:    &predecessor_map,
                failure_sources: &failure_sources,
                active_nodes:    &active_nodes,
                in_flight:       &in_flight,
                completed:       &completed,
                loop_managed:    &loop_managed,
            };
            let mut memo = HashMap::new();
            active_nodes.iter()
                .filter(|id| {
                    !in_flight.contains(*id)
                        && !completed.contains(*id)
                        && !loop_managed.contains(*id)
                        && !node_map.get(id.as_str()).map(|n| n.disabled).unwrap_or(false)
                        && readiness.is_ready(id.as_str(), &mut memo)
                })
                .cloned()
                .collect()
        };

        if ready.is_empty() && join_set.is_empty() {
            break; // All done — nothing running, nothing left to do.
        }

        if abort_error.is_some() && join_set.is_empty() {
            break; // Failure captured; in-flight tasks drained.
        }

        // ── 3. Spawn all ready nodes (skip if aborting). ─────────────────────
        if abort_error.is_none() {
            for node_id in ready {
                let node_def = match node_map.get(node_id.as_str()).copied() {
                    Some(n) => n,
                    None    => continue,
                };

                in_flight.insert(node_id.clone());

                // Loop node: collect body nodes before spawning so the parallel
                // scheduler never independently schedules them.
                if node_def.node_type_id == "loop" {
                    let body_nodes =
                        executor.collect_loop_body_nodes(&node_id, &workflow, &graph.topo_order);
                    for id in &body_nodes {
                        loop_managed.insert(id.clone());
                    }

                    let nid   = node_id.clone();
                    let exec  = Arc::clone(&executor);
                    let wf    = Arc::clone(&workflow);
                    let st    = Arc::clone(&state);
                    let ndef  = node_def.clone();
                    let topo  = graph.topo_order.clone();
                    let permit = Arc::clone(&semaphore)
                        .acquire_owned().await
                        .expect("semaphore is never closed — this is a bug");

                    join_set.spawn(async move {
                        let _permit = permit;
                        let result = match catch_panic(
                            exec.execute_loop_node(&nid, &ndef, &wf, &topo, &st),
                        ).await {
                            Ok(result) => result,
                            Err(panic_msg) => Err(format!("Loop node panicked: {panic_msg}")),
                        };
                        match result {
                            Ok(output) => NodeTaskResult {
                                node_id:         nid,
                                outcome:         NodeOutcome::LoopCompleted { output },
                                loop_body_nodes: body_nodes,
                            },
                            Err(err_msg) => NodeTaskResult {
                                node_id:         nid,
                                outcome:         NodeOutcome::LoopFailed { err_msg },
                                loop_body_nodes: body_nodes,
                            },
                        }
                    });
                    continue;
                }

                // Normal node.
                let node_impl = match executor.registry.get(&node_def.node_type_id) {
                    Some(n) => n,
                    None    => {
                        let nid = node_id.clone();
                        let type_id = node_def.node_type_id.clone();
                        join_set.spawn(async move {
                            NodeTaskResult {
                                node_id:         nid,
                                outcome:         NodeOutcome::Unregistered {
                                    err_msg: format!(
                                        "Node type '{}' is not registered", type_id
                                    ),
                                },
                                loop_body_nodes: vec![],
                            }
                        });
                        continue;
                    }
                };

                let nid    = node_id.clone();
                let exec   = Arc::clone(&executor);
                let wf     = Arc::clone(&workflow);
                let st     = Arc::clone(&state);
                let ndef   = node_def.clone();
                let vacc   = Arc::clone(&validation_acc);
                let permit = Arc::clone(&semaphore)
                    .acquire_owned().await
                    .expect("semaphore is never closed — this is a bug");

                join_set.spawn(async move {
                    let _permit = permit;
                    let panicked_id = nid.clone();
                    let work = async move {
                        let resolved_input = match exec.build_input(&wf, &ndef, &st, None).await {
                            Ok(input) => input,
                            Err(failure) => {
                                let err_msg = failure.error.as_ref().map(|e| e.message.clone()).unwrap_or_default();
                                return NodeTaskResult {
                                    node_id:         nid,
                                    outcome:         NodeOutcome::Failed { output: failure, attempts: 1, err_msg },
                                    loop_body_nodes: vec![],
                                };
                            }
                        };

                        // Schema validation: strict → fail; non-strict → warn and accumulate.
                        let schema_errors = WorkflowExecutor::validate_node_input(
                            &ndef.input_schema,
                            &exec.schema_view(&ndef, &resolved_input),
                        );
                        if !schema_errors.is_empty() {
                            if exec.config.strict_schema_validation {
                                let reason  = schema_errors.join("; ");
                                let err_msg = format!(
                                    "Input schema validation failed for node '{}': {}",
                                    nid, reason
                                );
                                let failure = NodeOutput::failure(
                                    NodeError::unrecoverable("SCHEMA_VIOLATION", err_msg.clone())
                                );
                                return NodeTaskResult {
                                    node_id:         nid,
                                    outcome:         NodeOutcome::SchemaFailed { failure, err_msg },
                                    loop_body_nodes: vec![],
                                };
                            } else {
                                // Collect messages without holding two locks simultaneously.
                                // Holding a tokio async write lock while blocking on a sync
                                // mutex would stall the runtime if vacc is ever contended.
                                let warnings: Vec<String> = {
                                    let mut s = st.write().await;
                                    schema_errors.iter().map(|msg| {
                                        let w = format!("[Schema] node '{}': {}", nid, msg);
                                        s.log(Some(&nid), LogLevel::Warn, w.clone());
                                        w
                                    }).collect()
                                }; // st write lock released here
                                vacc.lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .extend(warnings);
                            }
                        }

                        st.write().await.mark_running(&nid);
                        exec.emit_node_status(&wf.id, &nid, "running");

                        let (output, attempts) = exec
                            .execute_with_retry(node_impl, resolved_input, &ndef, &st)
                            .await;

                        if output.success {
                            let taken_port = WorkflowExecutor::resolve_taken_port(&output);
                            let variable = output.output.as_ref()
                                .and_then(crate::context::variable_write);
                            NodeTaskResult {
                                node_id:         nid,
                                outcome:         NodeOutcome::Succeeded {
                                    output, taken_port, variable,
                                },
                                loop_body_nodes: vec![],
                            }
                        } else {
                            let err_msg = output.error.as_ref()
                                .map(|e| e.message.clone())
                                .unwrap_or_default();
                            NodeTaskResult {
                                node_id:         nid,
                                outcome:         NodeOutcome::Failed { output, attempts, err_msg },
                                loop_body_nodes: vec![],
                            }
                        }
                    };
                    match catch_panic(work).await {
                        Ok(task_result) => task_result,
                        Err(panic_msg) => NodeTaskResult {
                            node_id:         panicked_id,
                            outcome:         NodeOutcome::Failed {
                                err_msg: format!("Node panicked: {panic_msg}"),
                                output:  panic_failure(&panic_msg),
                                attempts: 1,
                            },
                            loop_body_nodes: vec![],
                        },
                    }
                });
            }
        }

        // ── 4. Wait for one task to finish. ───────────────────────────────────
        if join_set.is_empty() {
            // Nothing in flight and nothing ready (both guards above passed) — done.
            break;
        }

        let task_result = match join_set.join_next().await {
            Some(Ok(r))  => r,
            Some(Err(e)) => {
                // A spawned task panicked. This is an internal bug — surface it.
                return Err(EngineError::Internal(
                    format!("Parallel executor task panicked: {}", e)
                ));
            }
            None => break,
        };

        let node_id         = task_result.node_id;
        let loop_body_nodes = task_result.loop_body_nodes;
        in_flight.remove(&node_id);
        completed.insert(node_id.clone());

        // ── 5. Process result and update routing state. ───────────────────────
        match task_result.outcome {
            NodeOutcome::Succeeded { output, taken_port, variable } => {
                if let Some((key, val)) = variable {
                    state.write().await.set_variable(key, val);
                }
                state.write().await.mark_succeeded(&node_id, output);
                executor.emit_node_status(&workflow.id, &node_id, "success");

                let (fallback_fired, drop_warn) = executor.activate_successors(
                    &node_id, &taken_port, &workflow, &mut active_nodes,
                );
                if let Some(msg) = drop_warn {
                    let node_type_id = node_map.get(node_id.as_str()).map(|n| n.node_type_id.as_str()).unwrap_or("");
                    if node_type_id != "output" {
                        let node_name = node_map.get(node_id.as_str()).map(|n| n.name.as_str()).unwrap_or(node_id.as_str());
                        let user_msg = msg.replacen(&node_id, node_name, 1);
                        state.write().await.log(Some(&node_id), LogLevel::Error, user_msg);
                    }
                }
                if fallback_fired && taken_port != "output" {
                    let node_name = node_map.get(node_id.as_str()).map(|n| n.name.as_str()).unwrap_or(node_id.as_str());
                    state.write().await.log(
                        Some(&node_id),
                        LogLevel::Warn,
                        format!(
                            "Node '{}': no edge found on port '{}' — fell back to 'output' \
                             port routing. Connect the '{}' port explicitly to suppress this.",
                            node_name, taken_port, taken_port
                        ),
                    );
                }
            }

            NodeOutcome::Failed { output, attempts, err_msg } => {
                let is_cancelled = output.error.as_ref()
                    .map(|e| e.code == super::CANCEL_ERROR_CODE)
                    .unwrap_or(false);
                state.write().await.mark_failed(&node_id, output, attempts);
                executor.emit_node_status(&workflow.id, &node_id, "error");

                if is_cancelled {
                    settle_in_flight(&mut join_set, &executor, &workflow.id, &state).await;
                    return Err(EngineError::ExecutionCancelled);
                }

                if !executor.route_node_failure(&node_id, &workflow, &graph, &mut active_nodes) {
                    abort_error.get_or_insert_with(|| format!(
                        "Node '{}' failed: {}",
                        node_map.get(node_id.as_str()).map_or(node_id.as_str(), |n| n.name.as_str()),
                        err_msg,
                    ));
                }
            }

            NodeOutcome::SchemaFailed { failure, err_msg } => {
                state.write().await.mark_failed(&node_id, failure, 1);
                executor.emit_node_status(&workflow.id, &node_id, "error");

                if !executor.route_node_failure(&node_id, &workflow, &graph, &mut active_nodes) {
                    abort_error.get_or_insert(err_msg);
                }
            }

            NodeOutcome::Unregistered { err_msg } => {
                let failure = NodeOutput::failure(
                    NodeError::unrecoverable("NODE_TYPE_NOT_REGISTERED", err_msg.clone())
                );
                state.write().await.mark_failed(&node_id, failure, 1);
                executor.emit_node_status(&workflow.id, &node_id, "error");

                if !executor.route_node_failure(&node_id, &workflow, &graph, &mut active_nodes) {
                    abort_error.get_or_insert(err_msg);
                }
            }

            NodeOutcome::LoopCompleted { output } => {
                state.write().await.mark_succeeded(&node_id, output);
                executor.emit_node_status(&workflow.id, &node_id, "success");

                let (_, drop_warn) = executor.activate_successors(
                    &node_id, "done", &workflow, &mut active_nodes,
                );
                if let Some(msg) = drop_warn {
                    let node_name = node_map.get(node_id.as_str()).map(|n| n.name.as_str()).unwrap_or(node_id.as_str());
                    let user_msg = msg.replacen(&node_id, node_name, 1);
                    state.write().await.log(Some(&node_id), LogLevel::Error, user_msg);
                }
                for body_id in loop_body_nodes {
                    completed.insert(body_id);
                }
            }

            NodeOutcome::LoopFailed { err_msg } => {
                let fail_output = NodeOutput::failure(
                    NodeError::unrecoverable("LOOP_ERROR", err_msg.clone())
                );
                state.write().await.mark_failed(&node_id, fail_output, 1);
                executor.emit_node_status(&workflow.id, &node_id, "error");

                // Mark body nodes complete so they are never scheduled.
                for body_id in loop_body_nodes {
                    completed.insert(body_id);
                }

                // execute_loop_node returns a plain String on error — no structured
                // error code survives to check against CANCEL_ERROR_CODE here, so
                // (matching sequential.rs's equivalent loop-Err handling) fall back
                // to the token's own state directly.
                if executor.config.cancel_token.as_ref().map(|t| t.is_cancelled()).unwrap_or(false) {
                    settle_in_flight(&mut join_set, &executor, &workflow.id, &state).await;
                    return Err(EngineError::ExecutionCancelled);
                }

                if !executor.route_node_failure(&node_id, &workflow, &graph, &mut active_nodes) {
                    abort_error.get_or_insert_with(|| format!(
                        "Node '{}' failed: {}",
                        node_map.get(node_id.as_str()).map_or(node_id.as_str(), |n| n.name.as_str()),
                        err_msg,
                    ));
                }
            }
        }
    }

    let validation_errors = validation_acc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    if let Some(error) = abort_error {
        return Ok(failed_result(&state, &workflow.id, error, validation_errors).await);
    }

    let s = state.read().await;
    Ok(WorkflowResult {
        execution_id:      s.execution_id.clone(),
        workflow_id:       workflow.id.clone(),
        success:           true,
        node_outputs:      (*s.snapshot().node_outputs).clone(),
        logs:              s.logs.clone(),
        error:             None,
        validation_errors,
    })
}

// ── parallel executor tests ──────────────────────────────────────────────
//
// These tests run with parallel_execution = true to exercise the JoinSet-based
// concurrent path. They use the same real WorkflowExecutor as integration tests,
// but with in-process mock nodes so no real I/O occurs.
#[cfg(test)]
mod tests {
    use super::super::{CredentialResolveError, CredentialResolver, WorkflowExecutor};
    use crate::error::EngineError;
    use crate::migration::CURRENT_VERSION;
    use crate::model::{NodeInput, NodeOutput, NodeType, Workflow, WorkflowEdge, WorkflowNode};
    use crate::node::{Node, NodeRegistry};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    struct NoopCreds;
    #[async_trait::async_trait]
    impl CredentialResolver for NoopCreds {
        async fn resolve(&self, _: &str) -> Result<crate::executor::SecretString, CredentialResolveError> {
            Err(CredentialResolveError::NotFound)
        }
    }

    struct InstantNode;
    #[async_trait::async_trait]
    impl Node for InstantNode {
        fn type_id(&self)        -> &'static str { "parallel_instant_test" }
        fn display_name(&self)   -> &'static str { "Instant" }
        fn node_type(&self)      -> NodeType     { NodeType::Utility }
        fn version(&self)        -> &'static str { "1.0" }
        fn input_schema(&self)   -> serde_json::Value { serde_json::json!({}) }
        fn output_schema(&self)  -> serde_json::Value { serde_json::json!({}) }
        async fn execute(&self, _: NodeInput) -> NodeOutput {
            NodeOutput::success(serde_json::json!({}))
        }
    }

    struct FailingNode;
    #[async_trait::async_trait]
    impl Node for FailingNode {
        fn type_id(&self)        -> &'static str { "parallel_failing_test" }
        fn display_name(&self)   -> &'static str { "Failing" }
        fn node_type(&self)      -> NodeType     { NodeType::Utility }
        fn version(&self)        -> &'static str { "1.0" }
        fn input_schema(&self)   -> serde_json::Value { serde_json::json!({}) }
        fn output_schema(&self)  -> serde_json::Value { serde_json::json!({}) }
        async fn execute(&self, _: NodeInput) -> NodeOutput {
            NodeOutput::failure(
                crate::error::NodeError::unrecoverable("PARALLEL_FAIL", "parallel test failure"),
            )
        }
    }

    // Sleeps 60s — only used to prove a mid-execute cancel interrupts it long
    // before that, not to exercise the sleep duration itself.
    struct SlowNode;
    #[async_trait::async_trait]
    impl Node for SlowNode {
        fn type_id(&self)        -> &'static str { "parallel_slow_test" }
        fn display_name(&self)   -> &'static str { "Slow" }
        fn node_type(&self)      -> NodeType     { NodeType::Utility }
        fn version(&self)        -> &'static str { "1.0" }
        fn input_schema(&self)   -> serde_json::Value { serde_json::json!({}) }
        fn output_schema(&self)  -> serde_json::Value { serde_json::json!({}) }
        async fn execute(&self, _: NodeInput) -> NodeOutput {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            NodeOutput::success(serde_json::json!({}))
        }
    }

    fn make_node(id: &str, type_id: &str) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            node_type_id: type_id.to_string(),
            node_type: NodeType::Utility,
            name: id.to_string(),
            config: serde_json::json!({}),
            credentials: HashMap::new(),
            input_schema: serde_json::json!({}),
            output_schema: serde_json::json!({}),
            retry: Default::default(),
            fallback_node: None,
            disabled: false,
            position: Default::default(),
        }
    }

    fn make_edge(from: &str, to: &str) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("e_{}_to_{}", from, to),
            from_node: from.to_string(),
            from_port: "output".to_string(),
            to_node: to.to_string(),
            to_port: "input".to_string(),
            condition: None,
            on_success: None,
            on_failure: None,
        }
    }

    #[tokio::test]
    async fn two_wires_into_a_single_port_fail_before_any_node_runs_in_both_modes() {
        for parallel in [false, true] {
            let mut registry = NodeRegistry::new();
            registry.register(Arc::new(InstantNode));
            let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);

            let workflow = Workflow {

                annotations: vec![],
                schema_version: CURRENT_VERSION.to_string(),
                id: "wf_arity".to_string(),
                name: "Arity".to_string(),
                description: String::new(),
                nodes: vec![
                    make_node("n_a", "parallel_instant_test"),
                    make_node("n_b", "parallel_instant_test"),
                    make_node("n_c", "parallel_instant_test"),
                ],
                edges: vec![make_edge("n_a", "n_c"), make_edge("n_b", "n_c")],
                metadata: Default::default(),
                max_duration_secs: None,
                unlimited_duration: false,
                parallel_execution: parallel,
                max_concurrent_nodes: None,
                settings: Default::default(),
            };

            let err = match executor.run(Arc::new(workflow), HashMap::new()).await {
                Err(e) => e,
                Ok(_) => panic!("parallel={parallel}: expected PortArityViolation, got a run result"),
            };
            assert!(
                matches!(&err, EngineError::PortArityViolation { node_id, port_id, count: 2 } if node_id == "n_c" && port_id == "input"),
                "parallel={parallel}: {err:?}"
            );
        }
    }

    // All nodes complete: three independent (no-edge) entry nodes run in parallel.
    // Every node must appear in node_outputs when all succeed.
    #[tokio::test]
    async fn parallel_all_nodes_complete_every_result_present() {
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(InstantNode));

        let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_max_concurrent_nodes(4);

        let workflow = Workflow {

            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: "wf_parallel_all".to_string(),
            name: "Parallel All".to_string(),
            description: String::new(),
            nodes: vec![
                make_node("n_a", "parallel_instant_test"),
                make_node("n_b", "parallel_instant_test"),
                make_node("n_c", "parallel_instant_test"),
            ],
            // No edges — all three are independent entry nodes.
            edges: vec![],
            metadata: Default::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: true,
            max_concurrent_nodes: Some(4),
            settings: Default::default(),
        };

        let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

        assert!(result.success, "all instant nodes must succeed; got: {:?}", result.error);
        assert!(result.node_outputs.contains_key("n_a"), "n_a must be in node_outputs");
        assert!(result.node_outputs.contains_key("n_b"), "n_b must be in node_outputs");
        assert!(result.node_outputs.contains_key("n_c"), "n_c must be in node_outputs");
    }

    // One node errors: failure is captured in WorkflowResult, no panic.
    // Topology: FailingNode (entry) → InstantNode.
    // FailingNode has no on_error route → abort → success=false with error message.
    // InstantNode (downstream) was never activated → must not appear in node_outputs.
    #[tokio::test]
    async fn parallel_one_node_errors_failure_captured_no_panic() {
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(FailingNode));
        registry.register(Arc::new(InstantNode));

        let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
            .with_parallel_execution(true);

        let workflow = Workflow {

            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: "wf_parallel_fail".to_string(),
            name: "Parallel Fail".to_string(),
            description: String::new(),
            nodes: vec![
                make_node("n_fail", "parallel_failing_test"),
                make_node("n_after", "parallel_instant_test"),
            ],
            edges: vec![make_edge("n_fail", "n_after")],
            metadata: Default::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: true,
            max_concurrent_nodes: None,
            settings: Default::default(),
        };

        let result = executor.run(Arc::new(workflow), HashMap::new()).await;

        assert!(result.is_ok(), "run() must not return Err for a node failure");
        let r = result.unwrap();
        assert!(!r.success, "workflow must be marked failed");
        assert!(r.error.is_some(), "error must be captured in WorkflowResult");
        // n_after was never activated (n_fail had no on_error edge).
        assert!(
            !r.node_outputs.contains_key("n_after"),
            "downstream node must not appear in node_outputs when upstream failed without routing"
        );
    }

    #[tokio::test]
    async fn failed_run_keeps_earlier_outputs_and_names_the_failed_node_in_both_modes() {
        for parallel in [false, true] {
            let mut registry = NodeRegistry::new();
            registry.register(Arc::new(FailingNode));
            registry.register(Arc::new(InstantNode));
            let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);

            let mut failing = make_node("n_fail", "parallel_failing_test");
            failing.name = "Fail Step".to_string();
            let workflow = Workflow {
                annotations: vec![],
                schema_version: CURRENT_VERSION.to_string(),
                id: "wf_keep_outputs".to_string(),
                name: "Keep Outputs".to_string(),
                description: String::new(),
                nodes: vec![make_node("n_ok", "parallel_instant_test"), failing],
                edges: vec![make_edge("n_ok", "n_fail")],
                metadata: Default::default(),
                max_duration_secs: None,
                unlimited_duration: false,
                parallel_execution: parallel,
                max_concurrent_nodes: None,
                settings: Default::default(),
            };

            let r = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();
            assert!(!r.success, "parallel={parallel}");
            assert!(r.node_outputs.contains_key("n_ok"), "parallel={parallel}");
            let error = r.error.unwrap();
            assert!(error.contains("'Fail Step'") && !error.contains("n_fail"), "parallel={parallel}: {error}");
        }
    }

    // Cancel fired mid-execute in parallel mode, on a node with an on_error
    // edge wired: the run must stop (Err(ExecutionCancelled)), not silently
    // route through on_error and keep going. No prior test in this module
    // exercised parallel-mode cancellation at all.
    #[tokio::test]
    async fn parallel_cancel_mid_execute_bypasses_on_error_route() {
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(SlowNode));
        registry.register(Arc::new(InstantNode));

        let token = CancellationToken::new();

        let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_cancel_token(token.clone());

        let workflow = Workflow {

            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: "wf_parallel_cancel".to_string(),
            name: "Parallel Cancel".to_string(),
            description: String::new(),
            nodes: vec![
                make_node("n_slow", "parallel_slow_test"),
                make_node("n_recover", "parallel_instant_test"),
            ],
            edges: vec![WorkflowEdge {
                id: "e_slow_on_error".to_string(),
                from_node: "n_slow".to_string(),
                from_port: "on_error".to_string(),
                to_node: "n_recover".to_string(),
                to_port: "input".to_string(),
                condition: None, on_success: None, on_failure: None,
            }],
            metadata: Default::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: true,
            max_concurrent_nodes: None,
            settings: Default::default(),
        };

        let cancel_token = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            cancel_token.cancel();
        });

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            executor.run(Arc::new(workflow), HashMap::new()),
        ).await;

        let result = result.expect(
            "run() did not return within 5s — cancellation did not interrupt the in-flight node"
        );
        assert!(
            matches!(result, Err(EngineError::ExecutionCancelled)),
            "expected ExecutionCancelled (on_error route must not mask a cancel); got {:?}", result
        );
    }

    // ── Merge scheduling ─────────────────────────────────────────────────

    macro_rules! test_node {
        ($name:ident, $type_id:literal, |$input:ident| $body:expr) => {
            struct $name;
            #[async_trait::async_trait]
            impl Node for $name {
                fn type_id(&self)        -> &'static str { $type_id }
                fn display_name(&self)   -> &'static str { $type_id }
                fn node_type(&self)      -> NodeType     { NodeType::Utility }
                fn version(&self)        -> &'static str { "1.0" }
                fn input_schema(&self)   -> serde_json::Value { serde_json::json!({}) }
                fn output_schema(&self)  -> serde_json::Value { serde_json::json!({}) }
                async fn execute(&self, $input: NodeInput) -> NodeOutput { $body }
            }
        };
    }

    // Leaves through the `left` port.
    test_node!(BranchLeftNode, "parallel_branch_left_test", |_input| {
        NodeOutput::success(serde_json::json!({ "branch": "left" }))
    });

    // Outputs its own node id so a merged value shows which nodes contributed.
    test_node!(EchoNode, "parallel_echo_test", |input| {
        NodeOutput::success(serde_json::json!({ "id": input.node_id }))
    });

    // Leaves through the `case_2` port, as a Switch does.
    test_node!(SwitchCaseTwoNode, "parallel_switch_case_two_test", |_input| {
        NodeOutput::success(serde_json::json!({ "port": "case_2" }))
    });

    test_node!(SleepEchoNode, "parallel_sleep_echo_test", |input| {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        NodeOutput::success(serde_json::json!({ "id": input.node_id }))
    });

    test_node!(SleepFailNode, "parallel_sleep_fail_test", |_input| {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        NodeOutput::failure(
            crate::error::NodeError::unrecoverable("PARALLEL_FAIL", "parallel test failure"),
        )
    });

    fn merge_test_registry() -> NodeRegistry {
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(crate::nodes::merge::MergeNode));
        registry.register(Arc::new(BranchLeftNode));
        registry.register(Arc::new(EchoNode));
        registry.register(Arc::new(SwitchCaseTwoNode));
        registry.register(Arc::new(SleepEchoNode));
        registry.register(Arc::new(SleepFailNode));
        registry
    }

    fn make_port_edge(from: &str, port: &str, to: &str) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("e_{}_{}_to_{}", from, port, to),
            from_port: port.to_string(),
            ..make_edge(from, to)
        }
    }

    fn make_workflow(
        id: &str,
        nodes: Vec<WorkflowNode>,
        edges: Vec<WorkflowEdge>,
        parallel: bool,
    ) -> Workflow {
        Workflow {
            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            nodes,
            edges,
            metadata: Default::default(),
            max_duration_secs: None,
            unlimited_duration: false,
            parallel_execution: parallel,
            max_concurrent_nodes: None,
            settings: Default::default(),
        }
    }

    // A branching node takes one of two routes and both rejoin at a Merge. The
    // Merge must run with the branch that was taken, in both modes, and its
    // value must hold only the nodes wired into it.
    #[tokio::test]
    async fn merge_runs_when_one_branch_is_untaken_and_ignores_unrelated_nodes() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_merge_rejoin",
                vec![
                    make_node("n_branch", "parallel_branch_left_test"),
                    make_node("n_left",   "parallel_echo_test"),
                    make_node("n_right",  "parallel_echo_test"),
                    make_node("n_other",  "parallel_echo_test"),
                    make_node("n_merge",  "merge"),
                ],
                vec![
                    make_port_edge("n_branch", "left", "n_left"),
                    make_port_edge("n_branch", "right", "n_right"),
                    make_edge("n_left", "n_merge"),
                    make_edge("n_right", "n_merge"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(!result.node_outputs.contains_key("n_right"), "parallel={parallel}");
            assert_eq!(
                result.node_outputs.get("n_merge"),
                Some(&serde_json::json!({ "n_left": { "id": "n_left" } })),
                "parallel={parallel}"
            );
        }
    }

    // A branch that has not started yet (its own predecessor is still running)
    // is pending, not untaken: the Merge must wait for it.
    #[tokio::test]
    async fn merge_waits_for_a_branch_that_has_not_started_yet() {
        let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_max_concurrent_nodes(8);
        let workflow = make_workflow(
            "wf_merge_pending",
            vec![
                make_node("n_fast",       "parallel_echo_test"),
                make_node("n_slow",       "parallel_sleep_echo_test"),
                make_node("n_after_slow", "parallel_echo_test"),
                make_node("n_merge",      "merge"),
            ],
            vec![
                make_edge("n_fast", "n_merge"),
                make_edge("n_slow", "n_after_slow"),
                make_edge("n_after_slow", "n_merge"),
            ],
            true,
        );

        let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

        assert!(result.success, "{:?}", result.error);
        assert_eq!(
            result.node_outputs.get("n_merge"),
            Some(&serde_json::json!({
                "n_fast":       { "id": "n_fast" },
                "n_after_slow": { "id": "n_after_slow" },
            })),
        );
    }

    // `n_recovery` has no edge from the failing node, so it looks untaken until
    // that node fails and routes to it through its `on_failure` edge. The Merge
    // must wait for it rather than run first without its output.
    #[tokio::test]
    async fn merge_waits_for_a_branch_reachable_only_through_on_failure() {
        let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_max_concurrent_nodes(8);
        let workflow = make_workflow(
            "wf_merge_on_failure",
            vec![
                make_node("n_branch",   "parallel_branch_left_test"),
                make_node("n_fast",     "parallel_echo_test"),
                make_node("n_dead",     "parallel_echo_test"),
                make_node("n_fail",     "parallel_sleep_fail_test"),
                make_node("n_never",    "parallel_echo_test"),
                make_node("n_recovery", "parallel_echo_test"),
                make_node("n_merge",    "merge"),
            ],
            vec![
                make_port_edge("n_branch", "left", "n_fast"),
                make_port_edge("n_branch", "right", "n_dead"),
                make_edge("n_dead", "n_recovery"),
                WorkflowEdge {
                    on_failure: Some("n_recovery".to_string()),
                    ..make_edge("n_fail", "n_never")
                },
                make_edge("n_fast", "n_merge"),
                make_edge("n_recovery", "n_merge"),
            ],
            true,
        );

        let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

        assert!(result.success, "{:?}", result.error);
        assert!(!result.node_outputs.contains_key("n_never"));
        assert_eq!(
            result.node_outputs.get("n_merge"),
            Some(&serde_json::json!({
                "n_fast":     { "id": "n_fast" },
                "n_recovery": { "id": "n_recovery" },
            })),
        );
    }

    #[tokio::test]
    async fn merge_does_not_wait_for_an_on_failure_target_that_has_no_wire_into_it() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_merge_failure_only_target",
                vec![
                    make_node("n_a",        "parallel_echo_test"),
                    make_node("n_b",        "parallel_echo_test"),
                    make_node("n_recovery", "parallel_echo_test"),
                    make_node("n_merge",    "merge"),
                ],
                vec![
                    WorkflowEdge {
                        on_failure: Some("n_recovery".to_string()),
                        ..make_edge("n_a", "n_b")
                    },
                    make_edge("n_b", "n_merge"),
                    make_edge("n_recovery", "n_merge"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(!result.node_outputs.contains_key("n_recovery"), "parallel={parallel}");
            assert_eq!(
                result.node_outputs.get("n_merge"),
                Some(&serde_json::json!({ "n_b": { "id": "n_b" } })),
                "parallel={parallel}",
            );
        }
    }

    #[tokio::test]
    async fn switch_untaken_cases_do_not_block_merge() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_merge_switch",
                vec![
                    make_node("n_switch", "parallel_switch_case_two_test"),
                    make_node("n_c1",     "parallel_echo_test"),
                    make_node("n_c2",     "parallel_echo_test"),
                    make_node("n_c3",     "parallel_echo_test"),
                    make_node("n_merge",  "merge"),
                ],
                vec![
                    make_port_edge("n_switch", "case_1", "n_c1"),
                    make_port_edge("n_switch", "case_2", "n_c2"),
                    make_port_edge("n_switch", "case_3", "n_c3"),
                    make_edge("n_c1", "n_merge"),
                    make_edge("n_c2", "n_merge"),
                    make_edge("n_c3", "n_merge"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(!result.node_outputs.contains_key("n_c1"), "parallel={parallel}");
            assert!(!result.node_outputs.contains_key("n_c3"), "parallel={parallel}");
            assert_eq!(
                result.node_outputs.get("n_merge"),
                Some(&serde_json::json!({ "n_c2": { "id": "n_c2" } })),
                "parallel={parallel}"
            );
        }
    }

    #[tokio::test]
    async fn merge_after_on_error_route_does_not_stall() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_merge_on_error",
                vec![
                    make_node("n_fail",     "parallel_sleep_fail_test"),
                    make_node("n_normal",   "parallel_echo_test"),
                    make_node("n_recovery", "parallel_echo_test"),
                    make_node("n_merge",    "merge"),
                ],
                vec![
                    make_port_edge("n_fail", "on_error", "n_recovery"),
                    make_port_edge("n_fail", "output", "n_normal"),
                    make_edge("n_normal", "n_merge"),
                    make_edge("n_recovery", "n_merge"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(!result.node_outputs.contains_key("n_normal"), "parallel={parallel}");
            assert_eq!(
                result.node_outputs.get("n_merge"),
                Some(&serde_json::json!({ "n_recovery": { "id": "n_recovery" } })),
                "parallel={parallel}"
            );
        }
    }

    #[tokio::test]
    async fn join_after_all_branches_dead_does_not_run() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(merge_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_merge_all_dead",
                vec![
                    make_node("n_branch", "parallel_branch_left_test"),
                    make_node("n_live",   "parallel_echo_test"),
                    make_node("n_dead_a", "parallel_echo_test"),
                    make_node("n_dead_b", "parallel_echo_test"),
                    make_node("n_merge",  "merge"),
                ],
                vec![
                    make_port_edge("n_branch", "left", "n_live"),
                    make_port_edge("n_branch", "right", "n_dead_a"),
                    make_port_edge("n_branch", "other", "n_dead_b"),
                    make_edge("n_dead_a", "n_merge"),
                    make_edge("n_dead_b", "n_merge"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(result.node_outputs.contains_key("n_live"), "parallel={parallel}");
            for id in ["n_dead_a", "n_dead_b", "n_merge"] {
                assert!(!result.node_outputs.contains_key(id), "parallel={parallel}: {id} ran");
            }
        }
    }

    // ── Failure routing, panics and statuses ─────────────────────────────

    struct StatusLog(std::sync::Mutex<Vec<(String, String)>>);
    impl crate::EventSink for StatusLog {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            if event == "node-status" {
                self.0.lock().unwrap().push((
                    payload["node_id"].as_str().unwrap_or_default().to_string(),
                    payload["status"].as_str().unwrap_or_default().to_string(),
                ));
            }
        }
    }

    impl StatusLog {
        fn new() -> Arc<Self> { Arc::new(Self(std::sync::Mutex::new(Vec::new()))) }
        fn statuses_of(&self, node_id: &str) -> Vec<String> {
            self.0.lock().unwrap().iter()
                .filter(|(id, _)| id == node_id)
                .map(|(_, status)| status.clone())
                .collect()
        }
    }

    test_node!(PanicNode, "parallel_panic_test", |_input| {
        if true { panic!("node exploded"); }
        NodeOutput::success(serde_json::json!({}))
    });

    struct CancelRunNode(CancellationToken);
    #[async_trait::async_trait]
    impl Node for CancelRunNode {
        fn type_id(&self)        -> &'static str { "parallel_cancel_run_test" }
        fn display_name(&self)   -> &'static str { "Cancel Run" }
        fn node_type(&self)      -> NodeType     { NodeType::Utility }
        fn version(&self)        -> &'static str { "1.0" }
        fn input_schema(&self)   -> serde_json::Value { serde_json::json!({}) }
        fn output_schema(&self)  -> serde_json::Value { serde_json::json!({}) }
        async fn execute(&self, _: NodeInput) -> NodeOutput {
            self.0.cancel();
            NodeOutput::success(serde_json::json!({}))
        }
    }

    fn failure_test_registry() -> NodeRegistry {
        let mut registry = NodeRegistry::new();
        registry.register(Arc::new(InstantNode));
        registry.register(Arc::new(FailingNode));
        registry.register(Arc::new(PanicNode));
        registry.register(Arc::new(SleepEchoNode));
        registry.register(Arc::new(SleepFailNode));
        registry
    }

    // `n_recover` is wired from `n_ok` and also from the failing node's on_error
    // port, so the failure's target is already active when the failure happens.
    #[tokio::test]
    async fn on_error_target_that_is_already_active_still_recovers_the_run() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(failure_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_shared_on_error_target",
                vec![
                    make_node("n_ok",      "parallel_instant_test"),
                    make_node("n_fail",    "parallel_failing_test"),
                    make_node("n_recover", "parallel_instant_test"),
                ],
                vec![
                    make_edge("n_ok", "n_fail"),
                    make_edge("n_ok", "n_recover"),
                    WorkflowEdge {
                        to_port: "on_error_input".to_string(),
                        ..make_port_edge("n_fail", "on_error", "n_recover")
                    },
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(result.node_outputs.contains_key("n_recover"), "parallel={parallel}");
        }
    }

    #[tokio::test]
    async fn unregistered_node_type_is_a_node_failure_in_both_modes() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(failure_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);

            let unrouted = make_workflow(
                "wf_unregistered",
                vec![make_node("n_ok", "parallel_instant_test"), make_node("n_ghost", "no_such_node_type")],
                vec![make_edge("n_ok", "n_ghost")],
                parallel,
            );
            let result = executor.run(Arc::new(unrouted), HashMap::new()).await
                .unwrap_or_else(|e| panic!("parallel={parallel}: {e:?}"));
            assert!(!result.success, "parallel={parallel}");
            assert!(result.node_outputs.contains_key("n_ok"), "parallel={parallel}");
            assert!(result.error.unwrap().contains("not registered"), "parallel={parallel}");
            assert!(!result.logs.is_empty(), "parallel={parallel}");

            let routed = make_workflow(
                "wf_unregistered_routed",
                vec![make_node("n_ghost", "no_such_node_type"), make_node("n_recover", "parallel_instant_test")],
                vec![make_port_edge("n_ghost", "on_error", "n_recover")],
                parallel,
            );
            let result = executor.run(Arc::new(routed), HashMap::new()).await.unwrap();
            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert!(result.node_outputs.contains_key("n_recover"), "parallel={parallel}");
        }
    }

    #[tokio::test]
    async fn panicking_node_fails_the_node_and_keeps_the_run_result_in_both_modes() {
        for parallel in [false, true] {
            let executor = WorkflowExecutor::new(Arc::new(failure_test_registry()), Arc::new(NoopCreds))
                .with_parallel_execution(parallel);
            let workflow = make_workflow(
                "wf_panic",
                vec![make_node("n_ok", "parallel_instant_test"), make_node("n_boom", "parallel_panic_test")],
                vec![make_edge("n_ok", "n_boom")],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await
                .unwrap_or_else(|e| panic!("parallel={parallel}: {e:?}"));

            assert!(!result.success, "parallel={parallel}");
            assert!(result.node_outputs.contains_key("n_ok"), "parallel={parallel}");
            let error = result.error.unwrap();
            assert!(error.contains("n_boom") && error.contains("node exploded"), "parallel={parallel}: {error}");
        }
    }

    // `n_slow` is still running when `n_fail` aborts the run; its output and the
    // first failure must both be in the result.
    #[tokio::test]
    async fn parallel_failure_result_includes_siblings_that_finish_afterwards_and_names_the_first_failure() {
        let executor = WorkflowExecutor::new(Arc::new(failure_test_registry()), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_max_concurrent_nodes(8);
        let workflow = make_workflow(
            "wf_abort_drain",
            vec![
                make_node("n_fail",       "parallel_failing_test"),
                make_node("n_slow",       "parallel_sleep_echo_test"),
                make_node("n_slow_fail",  "parallel_sleep_fail_test"),
            ],
            vec![],
            true,
        );

        let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

        assert!(!result.success);
        assert!(result.node_outputs.contains_key("n_slow"), "{:?}", result.node_outputs.keys());
        let error = result.error.unwrap();
        assert!(error.contains("n_fail") && !error.contains("n_slow_fail"), "{error}");
    }

    #[tokio::test]
    async fn parallel_run_accepts_the_largest_concurrency_limit() {
        let executor = WorkflowExecutor::new(Arc::new(failure_test_registry()), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_max_concurrent_nodes(usize::MAX);
        let workflow = make_workflow(
            "wf_huge_limit",
            vec![make_node("n_a", "parallel_instant_test")],
            vec![],
            true,
        );

        let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

        assert!(result.success, "{:?}", result.error);
    }

    // A cancel that lands after `n_cancel` finishes: `n_before` and `n_cancel`
    // already ran and must not be reported skipped; only `n_after` is.
    #[tokio::test]
    async fn cancel_reports_only_nodes_that_never_ran_as_skipped() {
        for parallel in [false, true] {
            let token = CancellationToken::new();
            let mut registry = failure_test_registry();
            registry.register(Arc::new(CancelRunNode(token.clone())));
            let log = StatusLog::new();
            let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
                .with_parallel_execution(parallel)
                .with_cancel_token(token)
                .with_event_sink(log.clone());
            let workflow = make_workflow(
                "wf_cancel_skips",
                vec![
                    make_node("n_before", "parallel_instant_test"),
                    make_node("n_cancel", "parallel_cancel_run_test"),
                    make_node("n_after",  "parallel_instant_test"),
                ],
                vec![make_edge("n_before", "n_cancel"), make_edge("n_cancel", "n_after")],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await;

            assert!(matches!(result, Err(EngineError::ExecutionCancelled)), "parallel={parallel}: {result:?}");
            assert_eq!(log.statuses_of("n_before"), ["running", "success"], "parallel={parallel}");
            assert_eq!(log.statuses_of("n_cancel"), ["running", "success"], "parallel={parallel}");
            assert_eq!(log.statuses_of("n_after"), ["skipped"], "parallel={parallel}");
        }
    }

    // Parallel cancel: every node that was running when the cancel arrived must end
    // as "error", not stay "running".
    #[tokio::test]
    async fn parallel_cancel_reports_a_final_status_for_every_node_that_was_running() {
        let token = CancellationToken::new();
        let mut registry = failure_test_registry();
        registry.register(Arc::new(SlowNode));
        let log = StatusLog::new();
        let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
            .with_parallel_execution(true)
            .with_cancel_token(token.clone())
            .with_event_sink(log.clone());
        let workflow = make_workflow(
            "wf_cancel_running",
            vec![make_node("n_slow_a", "parallel_slow_test"), make_node("n_slow_b", "parallel_slow_test")],
            vec![],
            true,
        );
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            token.cancel();
        });

        let result = executor.run(Arc::new(workflow), HashMap::new()).await;

        assert!(matches!(result, Err(EngineError::ExecutionCancelled)), "{result:?}");
        for id in ["n_slow_a", "n_slow_b"] {
            assert_eq!(log.statuses_of(id).last().map(String::as_str), Some("error"), "{id}");
        }
    }

    // A loop body node that ran must keep its final status once the outer walk
    // passes it again; a body node of a loop that ran zero times is skipped.
    #[tokio::test]
    async fn loop_body_nodes_that_ran_are_not_reported_skipped_afterwards() {
        use crate::nodes::loop_node::LoopNode;
        for parallel in [false, true] {
            let mut registry = failure_test_registry();
            registry.register(Arc::new(LoopNode));
            test_node!(SourceNode, "parallel_loop_source_test", |_input| {
                NodeOutput::success(serde_json::json!({ "items": ["a", "b"] }))
            });
            registry.register(Arc::new(SourceNode));
            let log = StatusLog::new();
            let executor = WorkflowExecutor::new(Arc::new(registry), Arc::new(NoopCreds))
                .with_parallel_execution(parallel)
                .with_event_sink(log.clone());
            let mut loop_node = make_node("n_loop", "loop");
            loop_node.config = serde_json::json!({ "array_field": "items", "source_node": "n_source" });
            let workflow = make_workflow(
                "wf_loop_statuses",
                vec![
                    make_node("n_source", "parallel_loop_source_test"),
                    loop_node,
                    make_node("n_body", "parallel_instant_test"),
                ],
                vec![
                    make_edge("n_source", "n_loop"),
                    make_port_edge("n_loop", "loop_body", "n_body"),
                ],
                parallel,
            );

            let result = executor.run(Arc::new(workflow), HashMap::new()).await.unwrap();

            assert!(result.success, "parallel={parallel}: {:?}", result.error);
            assert_eq!(log.statuses_of("n_body").last().map(String::as_str), Some("success"), "parallel={parallel}");
            assert!(!result.logs.iter().any(|l| l.message == "Node 'n_body' skipped"), "parallel={parallel}");
        }
    }
}
