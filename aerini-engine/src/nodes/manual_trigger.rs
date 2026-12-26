use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::{NodeInput, NodeOutput, NodeType};
use crate::node::{Node, NodePorts, PortArity, PortDefinition, PortPosition};

pub struct ManualTriggerNode;

#[async_trait]
impl Node for ManualTriggerNode {
    fn type_id(&self) -> &'static str { "manual_trigger" }
    fn display_name(&self) -> &'static str { "Manual Trigger" }
    fn node_type(&self) -> NodeType { NodeType::Action }
    fn version(&self) -> &'static str { "1.0.0" }
    fn description(&self) -> &'static str { "Run a workflow manually via the Run button in the app or the server API." }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "mock_payload": {
                    "type": "string",
                    "description": "Optional JSON text this node outputs on every run of the workflow"
                }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn ports(&self) -> NodePorts {
        NodePorts {
            inputs: vec![],
            outputs: vec![PortDefinition {
                id: "output".to_string(),
                label: "Start".to_string(),
                position: PortPosition::Right,
                port_type: None,
                arity: PortArity::Single,
            }],
        }
    }

    async fn execute(&self, input: NodeInput) -> NodeOutput {
        let text = match &input.input["mock_payload"] {
            Value::Null => "",
            Value::String(s) => s.trim(),
            other => {
                return NodeOutput::failure(NodeError::unrecoverable(
                    "INVALID_MOCK_PAYLOAD",
                    format!("mock_payload must be JSON written as text, got {other}"),
                ))
            }
        };
        if text.is_empty() {
            return NodeOutput::success_with_logs(
                json!({ "triggered": true, "timestamp": chrono::Utc::now().to_rfc3339() }),
                vec!["Manual trigger fired".to_string()],
            );
        }
        match serde_json::from_str::<Value>(text) {
            Ok(parsed) => NodeOutput::success_with_logs(
                parsed,
                vec!["Manual trigger fired with payload".to_string()],
            ),
            Err(e) => NodeOutput::success_with_logs(
                json!({ "payload": input.input["mock_payload"] }),
                vec![format!("Mock payload is not valid JSON ({e}); output as text in `payload`")],
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(config: Value) -> NodeOutput {
        ManualTriggerNode
            .execute(NodeInput {
                resolved_credentials: Default::default(),
                cancel_token: None,
                node_id: "t".to_string(),
                workflow_id: "wf".to_string(),
                execution_id: "exec".to_string(),
                input: config,
                context: Default::default(),
            })
            .await
    }

    #[tokio::test]
    async fn blank_payload_outputs_the_trigger_marker() {
        let out = run(json!({ "mock_payload": "  " })).await;
        assert_eq!(out.output.unwrap()["triggered"], json!(true));
    }

    #[tokio::test]
    async fn invalid_json_is_output_as_text_and_logged() {
        let out = run(json!({ "mock_payload": "{oops " })).await;
        assert_eq!(out.output.unwrap(), json!({ "payload": "{oops " }));
        assert!(out.logs[0].contains("not valid JSON"), "logs: {:?}", out.logs);
    }

    #[tokio::test]
    async fn payload_that_is_not_text_is_rejected() {
        let out = run(json!({ "mock_payload": { "a": 1 } })).await;
        assert_eq!(out.error.unwrap().code, "INVALID_MOCK_PAYLOAD");
    }
}
