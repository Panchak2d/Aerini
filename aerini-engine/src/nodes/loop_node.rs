use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::{NodeInput, NodeOutput, NodeType};
use crate::node::{Node, NodePorts, PortArity, PortDefinition, PortPosition};
use crate::expression::is_truthy;
use super::util::{cfg_u64_opt, traverse_dotpath};

/// One iteration per call: the executor re-runs this node, passing the position
/// in `__loop_<node id>_index` metadata, until the output says `done`.
pub struct LoopNode;

/// Output keys `item_var` and `index_var` may not take. The loop sets the first
/// group itself; the executor stores a run variable from any output that carries
/// the `_variable_*` pair.
const RESERVED_LOOP_OUTPUT_KEYS: &[&str] = &[
    "total", "item", "index", "all_results", "done",
    "__loop_node_id", "__loop_next_index", "__loop_total",
    "_variable_key", "_variable_value",
];

/// A string is false when, trimmed, it is empty, `0`, `null` or `false` in any
/// case. Types other than string, boolean and null are rejected.
fn stop_when_is_true(v: &Value) -> Result<bool, NodeError> {
    match v {
        Value::Null => Ok(false),
        Value::Bool(b) => Ok(*b),
        Value::String(s) => {
            let t = s.trim();
            Ok(!t.eq_ignore_ascii_case("false") && is_truthy(t))
        }
        other => Err(NodeError::unrecoverable(
            "INVALID_STOP_WHEN",
            format!("stop_when must be text (an expression or a value), got {}", other),
        )),
    }
}

fn var_name(v: &Value, default: &str) -> Result<String, NodeError> {
    match v {
        Value::Null => Ok(default.to_string()),
        Value::String(s) if s.trim().is_empty() => Ok(default.to_string()),
        Value::String(s) => Ok(s.clone()),
        other => Err(NodeError::unrecoverable(
            "INVALID_VAR_NAME",
            format!("item_var and index_var must be text, got {other}"),
        )),
    }
}

#[async_trait]
impl Node for LoopNode {
    fn type_id(&self) -> &'static str { "loop" }
    fn display_name(&self) -> &'static str { "Loop (For Each)" }
    fn node_type(&self) -> NodeType { NodeType::Logic }
    fn version(&self) -> &'static str { "2.0.0" }
    fn description(&self) -> &'static str { "Run a downstream branch once for each item in a list, then continue with the collected results." }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["array_field", "source_node"],
            "properties": {
                "array_field": {
                    "type": "string",
                    "description": "Dot-path to the array to iterate, e.g. 'items' or 'response.results'"
                },
                "source_node": {
                    "type": "string",
                    "description": "Node ID to read the array from."
                },
                "item_var": {
                    "type": "string",
                    "description": "Variable name for the current item (default: 'item')"
                },
                "index_var": {
                    "type": "string",
                    "description": "Variable name for the current index (default: 'index')"
                },
                "max_iterations": {
                    "type": "number",
                    "description": "Stop after this many items instead of the full array (default: no limit — every item runs). 0 or blank also means no limit. Can only lower the bound: a value larger than the array, or larger than the 10,000-item cap, has no effect beyond the array's own length."
                },
                "stop_when": {
                    "type": "string",
                    "description": "Optional. Checked before every item, including the first. If it resolves to true the loop stops and continues from Done. Empty, 'false' (any case), '0' and 'null' count as false; anything else is true. A reference to a node that has not run yet resolves to empty, so the first item always runs. Use an expression that reads an earlier item's result, e.g. {{Agent.output.finished}} or {{$vars.stop}}. Can only shorten the loop; Max Iterations and the array's length still apply."
                }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "items":       { "type": "array", "description": "The full array being iterated" },
                "total":       { "type": "number", "description": "Total number of items" },
                "item":        { "description": "Current item in the iteration" },
                "index":       { "type": "number", "description": "Current zero-based index" },
                "all_results": { "type": "array", "description": "Collected results from loop body executions" },
                "done":        { "type": "boolean", "description": "True when all items have been processed" },
                "stopped_early": { "type": "boolean", "description": "On the Done output: true when Stop When ended the loop before the array or Max Iterations did" },
                "stop_reason": { "type": ["string", "null"], "description": "On the Done output: \"stop_when\" when Stop When ended the loop, otherwise null" }
            }
        })
    }

    fn ports(&self) -> NodePorts {
        NodePorts {
            inputs: vec![PortDefinition {
                id: "input".to_string(), label: "In".to_string(), position: PortPosition::Left, port_type: None,
                arity: PortArity::Single,
            }],
            outputs: vec![
                PortDefinition { id: "loop_body".to_string(), label: "Each Item".to_string(), position: PortPosition::Right, port_type: None, arity: PortArity::Single },
                PortDefinition { id: "done".to_string(),      label: "Done".to_string(),      position: PortPosition::Right, port_type: None, arity: PortArity::Single },
            ],
        }
    }

    async fn execute(&self, input: NodeInput) -> NodeOutput {
        let array_field = match input.input["array_field"].as_str() {
            Some(f) if !f.is_empty() => f.to_string(),
            _ => return NodeOutput::failure(NodeError::unrecoverable("MISSING_FIELD", "array_field is required")),
        };

        let item_var = match var_name(&input.input["item_var"], "item") {
            Ok(name) => name,
            Err(e) => return NodeOutput::failure(e),
        };
        let index_var = match var_name(&input.input["index_var"], "index") {
            Ok(name) => name,
            Err(e) => return NodeOutput::failure(e),
        };

        // Each name may equal its own default key, which holds the same value.
        if (item_var != "item" && RESERVED_LOOP_OUTPUT_KEYS.contains(&item_var.as_str()))
            || (index_var != "index" && RESERVED_LOOP_OUTPUT_KEYS.contains(&index_var.as_str()))
        {
            return NodeOutput::failure(NodeError::unrecoverable(
                "RESERVED_VAR_NAME",
                format!(
                    "item_var/index_var cannot use a reserved name ({}). Choose a different name.",
                    RESERVED_LOOP_OUTPUT_KEYS.join(", ")
                ),
            ));
        }
        if item_var == index_var {
            return NodeOutput::failure(NodeError::unrecoverable(
                "RESERVED_VAR_NAME",
                "item_var and index_var must be different names.",
            ));
        }

        let source_node_value = &input.input["source_node"];
        let source_data: Value = if source_node_value.is_null() {
            return NodeOutput::failure(NodeError::unrecoverable(
                "SOURCE_NODE_REQUIRED",
                "source_node is required. Without it, there is no way to tell which node's array to iterate whenever more than one predecessor exposes an array at the same field path. Set source_node to the specific node whose array you want to iterate.",
            ));
        } else if let Some(source_node) = source_node_value.as_str() {
            match input.context.node_outputs.get(source_node) {
                Some(v) => v.clone(),
                None => return NodeOutput::failure(NodeError::unrecoverable(
                    "SOURCE_NOT_FOUND",
                    format!("Node '{}' has no output in context", source_node),
                )),
            }
        } else {
            return NodeOutput::failure(NodeError::unrecoverable(
                "INVALID_SOURCE_NODE",
                format!(
                    "source_node is set to a non-string value ({}), which is not a valid node ID",
                    source_node_value
                ),
            ));
        };

        let array = traverse_dotpath(&source_data, &array_field);
        let items = match array.as_array() {
            Some(a) => a.clone(),
            None => return NodeOutput::failure(NodeError::unrecoverable(
                "NOT_ARRAY",
                format!("Field '{}' is not an array or was not found. Make sure the source node ran successfully and the field path is correct.", array_field),
            )),
        };

        let raw_total = items.len();

        // Every iteration copies the array, so cost grows with its square.
        if raw_total > 10_000 {
            return NodeOutput::failure(NodeError::unrecoverable(
                "ARRAY_TOO_LARGE",
                format!("Array has {} items — maximum is 10,000 per loop. Split your data into smaller batches.", raw_total),
            ));
        }

        let total = match cfg_u64_opt(&input.input["max_iterations"], "max_iterations") {
            Ok(Some(m)) if m > 0 => raw_total.min(m as usize),
            Ok(_) => raw_total,
            Err(e) => return NodeOutput::failure(e),
        };

        let stop_requested = match stop_when_is_true(&input.input["stop_when"]) {
            Ok(b) => b,
            Err(e) => return NodeOutput::failure(e),
        };

        if total == 0 {
            return NodeOutput::success_with_logs(
                json!({
                    "items": [], "total": 0, "all_results": [], "done": true, "item": null, "index": 0,
                    "stopped_early": false, "stop_reason": null
                }),
                vec!["Loop: empty array, nothing to iterate".to_string()],
            );
        }

        let current_index = input.context.metadata
            .get(&format!("__loop_{}_index", input.node_id))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        if current_index >= total {
            // The executor replaces the empty `all_results` with the collected ones.
            let done_msg = if total < raw_total {
                format!("Loop complete: processed {}/{} items (stopped at max_iterations)", total, raw_total)
            } else {
                format!("Loop complete: processed {} items", total)
            };
            let processed: Vec<Value> = items.into_iter().take(total).collect();
            return NodeOutput::success_with_logs(
                json!({
                    "items": processed,
                    "total": total,
                    "all_results": [],
                    "done": true,
                    "item": null,
                    "index": current_index,
                    "stopped_early": false,
                    "stop_reason": null
                }),
                vec![done_msg],
            );
        }

        if stop_requested {
            let processed: Vec<Value> = items.into_iter().take(current_index).collect();
            return NodeOutput::success_with_logs(
                json!({
                    "items": processed,
                    "total": current_index,
                    "all_results": [],
                    "done": true,
                    "item": null,
                    "index": current_index,
                    "stopped_early": true,
                    "stop_reason": "stop_when"
                }),
                vec![format!(
                    "Loop stopped early: stop_when was true before item {} of {} (processed {})",
                    current_index + 1, total, current_index
                )],
            );
        }

        let current_item = items[current_index].clone();

        // `items` stays off iteration output so each pass doesn't carry the whole array.
        NodeOutput::success_with_logs(
            json!({
                "total": total,
                "item": current_item,
                item_var: current_item,
                "index": current_index,
                index_var: current_index,
                "all_results": [],
                "done": false,
                "__loop_node_id": input.node_id,
                "__loop_next_index": current_index + 1,
                "__loop_total": total
            }),
            vec![format!("Loop: item {}/{}", current_index + 1, total)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ExecutionContext;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn make_input(input: Value, outputs: HashMap<String, Value>) -> NodeInput {
        NodeInput {
            resolved_credentials: std::collections::HashMap::new(),
            cancel_token: None,
            node_id:      "test".to_string(),
            workflow_id:  "wf".to_string(),
            execution_id: "exec".to_string(),
            input,
            context: ExecutionContext {
                variables:    HashMap::new(),
                node_outputs: Arc::new(outputs),
                metadata:     HashMap::new(),
                ..Default::default()
            },
        }
    }

    fn abc_outputs() -> HashMap<String, Value> {
        HashMap::from([("n_a".to_string(), json!({ "items": [1, 2, 3] }))])
    }

    #[tokio::test]
    async fn non_string_source_node_returns_error() {
        let input = make_input(json!({ "array_field": "items", "source_node": 5 }), HashMap::new());
        let out = LoopNode.execute(input).await;
        assert_eq!(out.error.unwrap().code, "INVALID_SOURCE_NODE");
    }

    #[tokio::test]
    async fn nonexistent_string_source_node_returns_error() {
        let input = make_input(json!({ "array_field": "items", "source_node": "ghost" }), HashMap::new());
        let out = LoopNode.execute(input).await;
        assert_eq!(out.error.unwrap().code, "SOURCE_NOT_FOUND");
    }

    #[tokio::test]
    async fn absent_or_null_source_node_is_rejected_without_searching_upstream_outputs() {
        for cfg in [json!({ "array_field": "items" }), json!({ "array_field": "items", "source_node": null })] {
            let out = LoopNode.execute(make_input(cfg, abc_outputs())).await;
            assert_eq!(out.error.unwrap().code, "SOURCE_NODE_REQUIRED");
        }
    }

    #[tokio::test]
    async fn colliding_variable_names_are_rejected() {
        for (item_var, index_var) in [
            ("__loop_next_index", "index"),
            ("item", "done"),
            ("x", "x"),
            ("_variable_key", "index"),
            ("item", "_variable_value"),
        ] {
            let cfg = json!({ "array_field": "items", "source_node": "n_a", "item_var": item_var, "index_var": index_var });
            let out = LoopNode.execute(make_input(cfg, abc_outputs())).await;
            assert_eq!(out.error.expect(item_var).code, "RESERVED_VAR_NAME", "{item_var}/{index_var}");
        }
    }

    #[tokio::test]
    async fn distinct_non_reserved_vars_still_work() {
        let mut outputs = HashMap::new();
        outputs.insert("n_a".to_string(), json!({ "items": [10, 20, 30] }));
        let input = make_input(
            json!({
                "array_field": "items",
                "source_node": "n_a",
                "item_var": "row",
                "index_var": "row_num"
            }),
            outputs,
        );
        let out = LoopNode.execute(input).await;
        assert!(out.success, "expected success, got: {:?}", out.error);
        let data = out.output.unwrap();
        assert_eq!(data["item"], json!(10));
        assert_eq!(data["row"], json!(10));
        assert_eq!(data["index"], json!(0));
        assert_eq!(data["row_num"], json!(0));
    }

    #[tokio::test]
    async fn variable_name_that_is_not_text_is_rejected() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "item_var": 7 });
        let out = LoopNode.execute(make_input(cfg, abc_outputs())).await;
        assert_eq!(out.error.unwrap().code, "INVALID_VAR_NAME");
    }

    #[tokio::test]
    async fn absent_or_blank_variable_names_use_the_defaults() {
        for cfg in [
            json!({ "array_field": "items", "source_node": "n_a" }),
            json!({ "array_field": "items", "source_node": "n_a", "item_var": "", "index_var": " " }),
        ] {
            let out = LoopNode.execute(make_input(cfg, abc_outputs())).await;
            assert!(out.success, "expected success, got: {:?}", out.error);
            let data = out.output.unwrap();
            assert_eq!(data["item"], json!(1));
            assert_eq!(data["index"], json!(0));
            assert!(data.get("").is_none() && data.get(" ").is_none());
        }
    }

    #[tokio::test]
    async fn max_iterations_caps_the_iteration_total() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "max_iterations": 2 });
        let out = LoopNode.execute(make_input_at(cfg, json!([10, 20, 30, 40, 50]), 0)).await;
        let data = out.output.unwrap();
        assert_eq!(data["total"], json!(2));
        assert_eq!(data["done"], json!(false));
        assert_eq!(data["item"], json!(10));
    }

    #[tokio::test]
    async fn max_iterations_of_zero_or_above_the_length_runs_every_item() {
        for max in [0, 100] {
            let cfg = json!({ "array_field": "items", "source_node": "n_a", "max_iterations": max });
            let out = LoopNode.execute(make_input(cfg, abc_outputs())).await;
            assert_eq!(out.output.unwrap()["total"], json!(3), "max_iterations {max}");
        }
    }

    #[tokio::test]
    async fn done_output_items_are_truncated_to_total_when_max_iterations_caps() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "max_iterations": 2 });
        let out = LoopNode.execute(make_input_at(cfg, json!([10, 20, 30, 40, 50]), 2)).await;
        let data = out.output.unwrap();
        assert_eq!(data["done"], json!(true));
        assert_eq!(data["total"], json!(2));
        assert_eq!(data["items"], json!([10, 20]));
    }

    fn make_input_at(input: Value, items: Value, index: u64) -> NodeInput {
        let outputs = HashMap::from([("n_a".to_string(), json!({ "items": items }))]);
        let mut made = make_input(input, outputs);
        made.context.metadata.insert("__loop_test_index".to_string(), json!(index));
        made
    }

    #[tokio::test]
    async fn stop_when_true_ends_loop_and_reports_only_the_items_that_ran() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "stop_when": "true" });

        let out = LoopNode.execute(make_input_at(cfg.clone(), json!([10, 20, 30, 40, 50]), 2)).await;
        assert!(out.success, "expected success, got: {:?}", out.error);
        let data = out.output.unwrap();
        assert_eq!(data["done"], json!(true));
        assert_eq!(data["stopped_early"], json!(true));
        assert_eq!(data["stop_reason"], json!("stop_when"));
        assert_eq!(data["total"], json!(2));
        assert_eq!(data["items"], json!([10, 20]));
        assert_eq!(data["item"], json!(null));

        let out_first = LoopNode.execute(make_input_at(cfg, json!([10, 20, 30]), 0)).await;
        let first = out_first.output.unwrap();
        assert_eq!(first["done"], json!(true), "stop_when is checked before the first item too");
        assert_eq!(first["total"], json!(0));
        assert_eq!(first["items"], json!([]));
    }

    #[tokio::test]
    async fn stop_when_falsy_values_keep_loop_running() {
        for falsy in [json!(""), json!("  "), json!("false"), json!(" FALSE "), json!("0"), json!("null"), json!(false), json!(null)] {
            let cfg = json!({ "array_field": "items", "source_node": "n_a", "stop_when": falsy });
            let out = LoopNode.execute(make_input_at(cfg, json!([10, 20, 30]), 1)).await;
            assert!(out.success, "stop_when {falsy}: {:?}", out.error);
            let data = out.output.unwrap();
            assert_eq!(data["done"], json!(false), "stop_when {falsy} must not stop the loop");
            assert_eq!(data["item"], json!(20));
        }
    }

    #[tokio::test]
    async fn done_output_without_stop_when_reports_not_stopped_early() {
        for cfg in [
            json!({ "array_field": "items", "source_node": "n_a" }),
            json!({ "array_field": "items", "source_node": "n_a", "stop_when": "   " }),
        ] {
            let out = LoopNode.execute(make_input_at(cfg, json!([1, 2, 3]), 3)).await;
            let data = out.output.unwrap();
            assert_eq!(data["done"], json!(true));
            assert_eq!(data["total"], json!(3));
            assert_eq!(data["items"], json!([1, 2, 3]));
            assert_eq!(data["stopped_early"], json!(false));
            assert_eq!(data["stop_reason"], json!(null));
        }
    }

    #[tokio::test]
    async fn max_iterations_reached_first_wins_over_a_true_stop_when() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "max_iterations": 2, "stop_when": "true" });
        let out = LoopNode.execute(make_input_at(cfg, json!([10, 20, 30, 40, 50]), 2)).await;
        let data = out.output.unwrap();
        assert_eq!(data["done"], json!(true));
        assert_eq!(data["total"], json!(2));
        assert_eq!(data["items"], json!([10, 20]));
        assert_eq!(data["stopped_early"], json!(false));
        assert_eq!(data["stop_reason"], json!(null));
    }

    #[tokio::test]
    async fn stop_when_of_unsupported_type_is_rejected() {
        let cfg = json!({ "array_field": "items", "source_node": "n_a", "stop_when": ["x"] });
        let out = LoopNode.execute(make_input_at(cfg, json!([1]), 0)).await;
        assert!(!out.success);
        assert_eq!(out.error.unwrap().code, "INVALID_STOP_WHEN");
    }
}
