use std::collections::HashSet;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::{NodeInput, NodeOutput, NodeType};
use crate::node::{Node, NodePorts, PortArity};
use super::util::ordered_node_outputs_where;

/// `context.metadata` key under which the executor passes a Merge node the ids
/// of the upstream nodes it merges: those with a connection into this node,
/// taken on the port they actually left through, that produced an output.
pub const MERGE_UPSTREAM_IDS_KEY: &str = "__merge_upstream_ids";

/// Merges the outputs of the upstream nodes whose connection into this node fired.
/// `mode` "object" (the default) keys them by node id; "array" lists the values in
/// completion order (`context.execution_order`, latest completion of each node).
pub struct MergeNode;

#[async_trait]
impl Node for MergeNode {
    fn type_id(&self) -> &'static str { "merge" }
    fn display_name(&self) -> &'static str { "Merge" }
    fn node_type(&self) -> NodeType { NodeType::Logic }
    fn version(&self) -> &'static str { "1.0.0" }
    fn description(&self) -> &'static str { "Wait for all incoming parallel branches to complete, then continue as a single execution path." }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["object", "array"],
                    "description": "How to combine inputs: object (keyed by node ID) or array (values only)"
                }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "description": "The outputs of the upstream nodes wired into this one, merged into one value"
        })
    }

    fn ports(&self) -> NodePorts {
        let mut ports = NodePorts::default();
        if let Some(input) = ports.inputs.first_mut() {
            input.arity = PortArity::Multi;
        }
        ports
    }

    async fn execute(&self, input: NodeInput) -> NodeOutput {
        let mode = match &input.input["mode"] {
            Value::Null => "object",
            Value::String(s) if s.trim().is_empty() => "object",
            Value::String(s) if s == "object" || s == "array" => s.as_str(),
            other => {
                return NodeOutput::failure(NodeError::unrecoverable(
                    "INVALID_MODE",
                    format!("mode must be \"object\" or \"array\", got {other}"),
                ))
            }
        };

        let Some(ids) = input.context.metadata.get(MERGE_UPSTREAM_IDS_KEY).and_then(Value::as_array) else {
            return NodeOutput::failure(NodeError::unrecoverable(
                "MERGE_UPSTREAM_MISSING",
                "The engine did not say which nodes feed this Merge",
            ));
        };
        let upstream: HashSet<&str> = ids.iter().filter_map(Value::as_str).collect();

        let outputs = ordered_node_outputs_where(&input.context, |id| upstream.contains(id));
        let count = outputs.len();

        let merged = if mode == "array" {
            Value::Array(outputs.into_iter().map(|(_, v)| v).collect())
        } else {
            Value::Object(outputs.into_iter().collect())
        };

        NodeOutput::success_with_logs(
            merged,
            vec![format!("Merged {} upstream output(s) as {}", count, mode)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ExecutionContext;
    use std::sync::Arc;
    use std::collections::HashMap;

    #[test]
    fn input_port_accepts_multiple_wires() {
        let ports = MergeNode.ports();
        assert_eq!(ports.inputs.len(), 1);
        assert_eq!(ports.inputs[0].id, "input");
        assert_eq!(ports.inputs[0].arity, PortArity::Multi);
        assert_eq!(ports.outputs[0].arity, PortArity::Single);
    }

    /// `upstream: None` leaves the metadata key out.
    fn make_input_with_upstream(
        mode: Option<&str>,
        node_outputs: HashMap<String, Value>,
        order: Vec<&str>,
        upstream: Option<Vec<&str>>,
    ) -> NodeInput {
        let input = match mode {
            Some(m) => json!({ "mode": m }),
            None    => json!({}),
        };
        let mut metadata = HashMap::new();
        if let Some(ids) = upstream {
            metadata.insert(MERGE_UPSTREAM_IDS_KEY.to_string(), json!(ids));
        }
        NodeInput {
            resolved_credentials: std::collections::HashMap::new(),
            cancel_token: None,
            node_id: "n1".to_string(),
            workflow_id: "wf".to_string(),
            execution_id: "exec".to_string(),
            input,
            context: ExecutionContext {
                variables: HashMap::new(),
                node_outputs: Arc::new(node_outputs),
                metadata,
                execution_order: Arc::new(order.into_iter().map(String::from).collect()),
            },
        }
    }

    /// Every key in `node_outputs` is an upstream node of this Merge.
    fn make_input(mode: Option<&str>, node_outputs: HashMap<String, Value>) -> NodeInput {
        let ids: Vec<String> = node_outputs.keys().cloned().collect();
        let upstream = Some(ids.iter().map(String::as_str).collect());
        make_input_with_upstream(mode, node_outputs, vec![], upstream)
    }

    #[tokio::test]
    async fn object_mode_keys_outputs_by_node_id_and_logs_the_count() {
        for mode in [None, Some(""), Some("object")] {
            let outputs = HashMap::from([
                ("node_a".to_string(), json!({ "x": 1 })),
                ("node_b".to_string(), json!(42)),
            ]);
            let out = MergeNode.execute(make_input(mode, outputs)).await;
            assert_eq!(out.output.unwrap(), json!({ "node_a": { "x": 1 }, "node_b": 42 }), "mode {mode:?}");
            assert!(out.logs[0].contains("Merged 2 upstream"), "logs: {:?}", out.logs);
        }
    }

    #[tokio::test]
    async fn unknown_mode_is_rejected() {
        for mode in ["Array", "list"] {
            let out = MergeNode.execute(make_input(Some(mode), HashMap::new())).await;
            assert_eq!(out.error.expect(mode).code, "INVALID_MODE");
        }
    }

    #[tokio::test]
    async fn object_mode_excludes_nodes_that_are_not_upstream() {
        let outputs = HashMap::from([
            ("wired".to_string(), json!({ "x": 1 })),
            ("unrelated".to_string(), json!({ "secret": true })),
        ]);
        let input = make_input_with_upstream(None, outputs, vec![], Some(vec!["wired"]));
        let out = MergeNode.execute(input).await;
        assert_eq!(out.output.unwrap(), json!({ "wired": { "x": 1 } }));
    }

    #[tokio::test]
    async fn array_mode_orders_the_selected_subset_by_completion_order() {
        let outputs = HashMap::from([
            ("z".to_string(), json!(20)),
            ("m".to_string(), json!(99)),
            ("a".to_string(), json!(10)),
        ]);
        let input = make_input_with_upstream(Some("array"), outputs, vec!["z", "m", "a"], Some(vec!["a", "z"]));
        let out = MergeNode.execute(input).await;
        assert_eq!(out.output.unwrap(), json!([20, 10]));
    }

    #[tokio::test]
    async fn no_upstream_nodes_returns_an_empty_value_even_when_other_outputs_exist() {
        for (mode, empty) in [("object", json!({})), ("array", json!([]))] {
            let outputs = HashMap::from([("other".to_string(), json!(1))]);
            let input = make_input_with_upstream(Some(mode), outputs, vec![], Some(vec![]));
            let out = MergeNode.execute(input).await;
            assert_eq!(out.output.unwrap(), empty, "mode {mode}");
        }
    }

    #[tokio::test]
    async fn missing_upstream_list_fails() {
        let out = MergeNode.execute(make_input_with_upstream(None, HashMap::new(), vec![], None)).await;
        assert_eq!(out.error.unwrap().code, "MERGE_UPSTREAM_MISSING");
    }
}
