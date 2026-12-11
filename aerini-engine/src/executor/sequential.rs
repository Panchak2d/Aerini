//! Sequential execution path for [`super::WorkflowExecutor`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::context::{new_shared_state, LogLevel, SharedExecutionState};
use crate::error::{EngineError, NodeError};
use crate::graph::{validate_port_arity, ExecutionGraph};
use crate::model::{NodeOutput, Workflow};

use super::{WorkflowExecutor, WorkflowResult};
use super::parallel::{catch_panic, panic_failure, run_inner_parallel};

/// The result of a run that stopped on a node failure with nowhere to route it.
/// Carries everything recorded so far, including nodes that finished after the failure.
pub(super) async fn failed_result(
    state:             &SharedExecutionState,
    workflow_id:       &str,
    error:             String,
    validation_errors: Vec<String>,
) -> WorkflowResult {
    let s = state.read().await;
    WorkflowResult {
        execution_id: s.execution_id.clone(),
        workflow_id:  workflow_id.to_string(),
        success:      false,
        node_outputs: (*s.snapshot().node_outputs).clone(),
        logs:         s.logs.clone(),
        error:        Some(error),
        validation_errors,
    }
}

impl WorkflowExecutor {
    /// Sends a failed node's run to its `on_error` successors, or to its `on_failure`
    /// target when it has no `on_error` edge. Returns `false` when the failure has
    /// nowhere to go and the run must stop. An `on_error` target that is already active
    /// through another predecessor still counts as wired.
    pub(super) fn route_node_failure(
        &self,
        node_id:      &str,
        workflow:     &Workflow,
        graph:        &ExecutionGraph,
        active_nodes: &mut HashSet<String>,
    ) -> bool {
        let mut on_error_wired = false;
        for edge in workflow.edges.iter().filter(|e| e.from_node == node_id && e.from_port == "on_error") {
            active_nodes.insert(edge.to_node.clone());
            on_error_wired = true;
        }
        if on_error_wired {
            return true;
        }
        match self.find_failure_route(node_id, graph) {
            Some(target) => {
                active_nodes.insert(target);
                true
            }
            None => false,
        }
    }

    pub(super) async fn run_inner(
        &self,
        workflow: Arc<Workflow>,
        initial_variables: HashMap<String, Value>,
    ) -> Result<WorkflowResult, EngineError> {
        validate_port_arity(&workflow, &self.registry)?;

        let state = new_shared_state(&workflow.id, initial_variables);
        let result = if self.config.parallel_execution {
            let executor_arc = Arc::new(self.clone());
            run_inner_parallel(executor_arc, workflow, state.clone()).await
        } else {
            self.run_inner_sequential(workflow, state.clone()).await
        };
        match result {
            Ok(r) => Ok(Self::redact_result(&state, r).await),
            Err(e) => Err(Self::redact_error(&state, e).await),
        }
    }

    async fn run_inner_sequential(
        &self,
        workflow: Arc<Workflow>,
        state: SharedExecutionState,
    ) -> Result<WorkflowResult, EngineError> {
        let graph = ExecutionGraph::build(&workflow)?;

        // Accumulates schema validation warnings (warn mode) or errors (strict mode).
        let mut validation_warnings: Vec<String> = Vec::new();

        // O(1) node lookup for the hot path. The existing Workflow::node() method
        // is kept for Tauri / test callers outside the executor.
        let node_map: HashMap<&str, &crate::model::WorkflowNode> =
            workflow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

        {
            let mut s = state.write().await;
            s.log(None, LogLevel::Info, format!("Workflow '{}' started", workflow.name));
        }

        let mut active_nodes: HashSet<String> = graph.entry_nodes.iter().cloned().collect();

        {
            let mut s = state.write().await;
            for entry_id in &graph.entry_nodes {
                if let Some(node_def) = node_map.get(entry_id.as_str()).copied() {
                    let is_trigger_plugin = self.registry.get(&node_def.node_type_id)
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

        for (position, node_id) in graph.topo_order.iter().enumerate() {
            // Cancel check — runs between every node; skips the active nodes that have not run yet.
            if self.config.cancel_token.as_ref().map(|t| t.is_cancelled()).unwrap_or(false) {
                let pending: Vec<&String> = graph.topo_order[position..]
                    .iter()
                    .filter(|id| active_nodes.contains(*id))
                    .collect();
                {
                    let mut s = state.write().await;
                    for id in &pending { s.mark_skipped(id); }
                }
                for id in &pending {
                    self.emit_node_status(&workflow.id, id, "skipped");
                }
                return Err(EngineError::ExecutionCancelled);
            }

            if !active_nodes.contains(node_id) {
                // A loop body node already ran inside its loop and keeps that status.
                let already_ran = state.read().await.node_status(node_id).is_some();
                if !already_ran {
                    state.write().await.mark_skipped(node_id);
                    self.emit_node_status(&workflow.id, node_id, "skipped");
                }
                continue;
            }

            let node_def = match node_map.get(node_id.as_str()).copied() {
                Some(n) => n,
                None => {
                    return Ok(failed_result(
                        &state,
                        &workflow.id,
                        format!(
                            "Internal error: node '{}' in topo_order but not in workflow nodes \
                             — this is a bug, please report it",
                            node_id
                        ),
                        validation_warnings,
                    ).await);
                }
            };

            // Disabled node: skip execution, pass output to successors.
            if node_def.disabled {
                {
                    let mut s = state.write().await;
                    s.log(Some(node_id), LogLevel::Info, format!("Node '{}' is disabled — skipped", node_def.name));
                    s.mark_skipped(node_id);
                }
                self.emit_node_status(&workflow.id, node_id, "skipped");
                // Activate output successors so the chain continues through the disabled node.
                let (_, drop_warn) = self.activate_successors(node_id, "output", &workflow, &mut active_nodes);
                if let Some(msg) = drop_warn {
                    if node_def.node_type_id != "output" {
                        let user_msg = msg.replacen(node_id, &node_def.name, 1);
                        state.write().await.log(Some(node_id), LogLevel::Error, user_msg);
                    }
                }
                continue;
            }

            // Loop node: run the full iteration inline so body nodes
            // are not re-visited by the outer topo loop.
            if node_def.node_type_id == "loop" {
                let loop_result = match catch_panic(
                    self.execute_loop_node(node_id, node_def, &workflow, &graph.topo_order, &state),
                ).await {
                    Ok(result) => result,
                    Err(panic_msg) => Err(format!("Loop node panicked: {panic_msg}")),
                };
                match loop_result {
                    Ok(done_output) => {
                        state.write().await.mark_succeeded(node_id, done_output);
                        self.emit_node_status(&workflow.id, node_id, "success");
                        // Activate only the "done" port successors; body nodes were
                        // already executed inside execute_loop_node.
                        let (_, drop_warn) = self.activate_successors(node_id, "done", &workflow, &mut active_nodes);
                        if let Some(msg) = drop_warn {
                            if node_def.node_type_id != "output" {
                                let user_msg = msg.replacen(node_id, &node_def.name, 1);
                                state.write().await.log(Some(node_id), LogLevel::Error, user_msg);
                            }
                        }
                        // Mark all body nodes as handled so the outer loop skips them.
                        let body_node_ids =
                            self.collect_loop_body_nodes(node_id, &workflow, &graph.topo_order);
                        for body_id in &body_node_ids {
                            active_nodes.remove(body_id);
                        }
                    }
                    Err(err_msg) => {
                        // If a loop node was cancelled, propagate as ExecutionCancelled
                        // rather than treating as a workflow failure.
                        if self.config.cancel_token.as_ref().map(|t| t.is_cancelled()).unwrap_or(false) {
                            return Err(EngineError::ExecutionCancelled);
                        }
                        let fail_output = NodeOutput::failure(
                            crate::error::NodeError::unrecoverable("LOOP_ERROR", err_msg.clone()),
                        );
                        state.write().await.mark_failed(node_id, fail_output, 1);
                        self.emit_node_status(&workflow.id, node_id, "error");

                        if !self.route_node_failure(node_id, &workflow, &graph, &mut active_nodes) {
                            return Ok(failed_result(
                                &state,
                                &workflow.id,
                                format!("Node '{}' failed: {}", node_def.name, err_msg),
                                validation_warnings,
                            ).await);
                        }
                    }
                }
                continue;
            }

            let Some(node_impl) = self.registry.get(&node_def.node_type_id) else {
                let err_msg = format!("Node type '{}' is not registered", node_def.node_type_id);
                let failure = NodeOutput::failure(
                    NodeError::unrecoverable("NODE_TYPE_NOT_REGISTERED", err_msg.clone()),
                );
                state.write().await.mark_failed(node_id, failure, 1);
                self.emit_node_status(&workflow.id, node_id, "error");
                if !self.route_node_failure(node_id, &workflow, &graph, &mut active_nodes) {
                    return Ok(failed_result(&state, &workflow.id, err_msg, validation_warnings).await);
                }
                continue;
            };

            let built_input = match catch_panic(self.build_input(&workflow, node_def, &state, None)).await {
                Ok(result) => result,
                Err(panic_msg) => Err(panic_failure(&panic_msg)),
            };
            let resolved_input = match built_input {
                Ok(input) => input,
                Err(failure) => {
                    let err_msg = failure.error.as_ref().map(|e| e.message.clone()).unwrap_or_default();
                    state.write().await.mark_failed(node_id, failure, 1);
                    self.emit_node_status(&workflow.id, node_id, "error");
                    if !self.route_node_failure(node_id, &workflow, &graph, &mut active_nodes) {
                        return Ok(failed_result(&state, &workflow.id, err_msg, validation_warnings).await);
                    }
                    continue;
                }
            };

            // Validate resolved input against the node's declared input schema.
            // In non-strict mode: logs warnings and continues.
            // In strict mode: returns Some(failure) → treated identically to a node execution failure.
            let schema_failure = {
                let schema_input = self.schema_view(node_def, &resolved_input);
                self.check_schema(&node_def.input_schema, &schema_input, node_id, &state, &mut validation_warnings)
                    .await
            };
            if let Some(validation_failure) = schema_failure {
                let err_msg = validation_failure
                    .error
                    .as_ref()
                    .map(|e| e.message.clone())
                    .unwrap_or_default();

                state.write().await.mark_failed(node_id, validation_failure, 1);
                self.emit_node_status(&workflow.id, node_id, "error");

                if !self.route_node_failure(node_id, &workflow, &graph, &mut active_nodes) {
                    return Ok(failed_result(&state, &workflow.id, err_msg, validation_warnings).await);
                }
                continue;
            }

            state.write().await.mark_running(node_id);
            self.emit_node_status(&workflow.id, node_id, "running");

            let (output, actual_attempts) = match catch_panic(
                self.execute_with_retry(node_impl, resolved_input, node_def, &state),
            ).await {
                Ok(done) => done,
                Err(panic_msg) => (panic_failure(&panic_msg), 1),
            };

            if output.success {
                let taken_port = Self::resolve_taken_port(&output);

                {
                    let mut s = state.write().await;
                    if let Some((key, v)) = output.output.as_ref().and_then(crate::context::variable_write) {
                        s.set_variable(key, v);
                    }
                    s.mark_succeeded(node_id, output);
                }
                self.emit_node_status(&workflow.id, node_id, "success");

                let (fallback_fired, drop_warn) = self.activate_successors(
                    node_id, &taken_port, &workflow, &mut active_nodes,
                );
                if drop_warn.is_some() || (fallback_fired && taken_port != "output") {
                    let mut s = state.write().await;
                    if let Some(msg) = drop_warn {
                        if node_def.node_type_id != "output" {
                            s.log(Some(node_id), LogLevel::Error, msg.replacen(node_id, &node_def.name, 1));
                        }
                    }
                    if fallback_fired && taken_port != "output" {
                        s.log(
                            Some(node_id),
                            LogLevel::Warn,
                            format!(
                                "Node '{}': no edge found on port '{}' — fell back to 'output' \
                                 port routing. Connect the '{}' port explicitly to suppress this.",
                                node_def.name, taken_port, taken_port
                            ),
                        );
                    }
                }
            } else {
                let is_cancelled = output.error.as_ref()
                    .map(|e| e.code == super::CANCEL_ERROR_CODE)
                    .unwrap_or(false);
                let err_msg = output
                    .error
                    .as_ref()
                    .map(|e| e.message.clone())
                    .unwrap_or_default();

                state.write().await.mark_failed(node_id, output, actual_attempts);
                self.emit_node_status(&workflow.id, node_id, "error");

                if is_cancelled {
                    return Err(EngineError::ExecutionCancelled);
                }

                if !self.route_node_failure(node_id, &workflow, &graph, &mut active_nodes) {
                    return Ok(failed_result(
                        &state,
                        &workflow.id,
                        format!("Node '{}' failed: {}", node_def.name, err_msg),
                        validation_warnings,
                    ).await);
                }
            }
        }

        let s = state.read().await;
        Ok(WorkflowResult {
            execution_id: s.execution_id.clone(),
            workflow_id:  workflow.id.clone(),
            success:      true,
            node_outputs: (*s.snapshot().node_outputs).clone(),
            logs:         s.logs.clone(),
            error:        None,
            validation_errors: validation_warnings,
        })
    }
}
