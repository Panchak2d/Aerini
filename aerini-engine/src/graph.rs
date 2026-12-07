//! Execution graph — petgraph wrapper for workflow structure validation and ordering.
//!
//! [`ExecutionGraph::build`] consumes a [`crate::model::Workflow`] and produces:
//!
//! - A `DiGraph<String, EdgeMeta>` (node IDs as weights).
//! - A topological execution order (`topo_order`) in which an `on_failure` target comes
//!   after the node that routes to it.
//! - The set of entry nodes (no incoming edge and not an `on_failure` target).
//!
//! Errors returned by `build()`:
//! - [`crate::error::EngineError::DuplicateNodeId`] — two nodes share an ID.
//! - [`crate::error::EngineError::CycleDetected`] — workflow has a cycle.
//! - [`crate::error::EngineError::UnknownNodeReference`] — an edge references a node ID
//!   that does not exist in `workflow.nodes`.
//! - [`crate::error::EngineError::UnreachableNode`] — a node no entry node can reach, by a wire or an `on_failure` route.
//! - [`crate::error::EngineError::NoEntryNodes`] — every node has at least one incoming
//!   edge; the executor would have no starting point.
//!
//! [`validate_port_arity`] is separate from `build()` because arity belongs to a node
//! type's ports, and dynamic-port nodes derive theirs from config, so it needs the node
//! registry that `build()` does not receive. The executors call it before `build()`.
//!
//! `reachable_from()` runs BFS to determine which nodes are reachable from a given start.
//! The executor uses this to skip nodes that are downstream of a disabled or failing node
//! when fallback routing is not configured.

use petgraph::algo::{is_cyclic_directed, toposort};
use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::visit::Bfs;
use std::collections::{HashMap, HashSet};

use crate::error::EngineError;
use crate::model::{Workflow, WorkflowNode};
use crate::node::{NodeRegistry, PortArity};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct EdgeMeta {
    pub edge_id: String,
    pub from_port: String,
    pub to_port: String,
    pub condition: Option<String>,
    pub on_success: Option<String>,
    pub on_failure: Option<String>,
}

pub struct ExecutionGraph {
    pub graph: DiGraph<String, EdgeMeta>,
    pub index_map: HashMap<String, NodeIndex>,
    pub entry_nodes: Vec<String>,
    pub topo_order: Vec<String>,
}

impl ExecutionGraph {
    pub fn build(workflow: &Workflow) -> Result<Self, EngineError> {
        let mut graph: DiGraph<String, EdgeMeta> = DiGraph::new();
        let mut index_map: HashMap<String, NodeIndex> = HashMap::new();

        for node in &workflow.nodes {
            if index_map.contains_key(&node.id) {
                return Err(EngineError::DuplicateNodeId(node.id.clone()));
            }
            let idx = graph.add_node(node.id.clone());
            index_map.insert(node.id.clone(), idx);
        }

        for edge in &workflow.edges {
            if !index_map.contains_key(&edge.from_node) {
                return Err(EngineError::UnknownNodeReference(edge.from_node.clone()));
            }
            if !index_map.contains_key(&edge.to_node) {
                return Err(EngineError::UnknownNodeReference(edge.to_node.clone()));
            }
            if let Some(ref s) = edge.on_success {
                if !index_map.contains_key(s) {
                    return Err(EngineError::UnknownNodeReference(s.clone()));
                }
            }
            if let Some(ref f) = edge.on_failure {
                if !index_map.contains_key(f) {
                    return Err(EngineError::UnknownNodeReference(f.clone()));
                }
            }
        }

        for edge in &workflow.edges {
            let from_idx = index_map[&edge.from_node];
            let to_idx = index_map[&edge.to_node];
            graph.add_edge(from_idx, to_idx, EdgeMeta {
                edge_id: edge.id.clone(),
                from_port: edge.from_port.clone(),
                to_port: edge.to_port.clone(),
                condition: edge.condition.clone(),
                on_success: edge.on_success.clone(),
                on_failure: edge.on_failure.clone(),
            });
        }

        if is_cyclic_directed(&graph) {
            let cycle_node = Self::find_cycle_node(&graph, &index_map);
            return Err(EngineError::CycleDetected(cycle_node));
        }

        // `on_failure` targets are activated by the failing node without a wire between
        // them, so ordering, entry detection and reachability all use the wires plus
        // one failing-node -> target link per `on_failure` pointer.
        let mut routed: DiGraph<(), ()> = DiGraph::with_capacity(graph.node_count(), graph.edge_count());
        for _ in 0..graph.node_count() {
            routed.add_node(());
        }
        for edge in &workflow.edges {
            routed.update_edge(index_map[&edge.from_node], index_map[&edge.to_node], ());
            if let Some(ref target) = edge.on_failure {
                routed.update_edge(index_map[&edge.from_node], index_map[target], ());
            }
        }

        let topo_indices = match toposort(&routed, None) {
            Ok(v) => v,
            Err(cycle) => return Err(EngineError::CycleDetected(format!(
                "{} (an on_failure route points back to a node that runs before it)",
                graph[cycle.node_id()]
            ))),
        };

        let topo_order: Vec<String> = topo_indices.iter()
            .map(|idx| graph[*idx].clone())
            .collect();

        let entry_nodes: Vec<String> = workflow.nodes.iter()
            .filter(|n| {
                let idx = index_map[&n.id];
                routed.neighbors_directed(idx, petgraph::Direction::Incoming).count() == 0
            })
            .map(|n| n.id.clone())
            .collect();

        if entry_nodes.is_empty() {
            return Err(EngineError::NoEntryNodes);
        }

        let reachable = Self::reachable_nodes(&routed, &index_map, &entry_nodes);
        for node in &workflow.nodes {
            if !reachable.contains(&index_map[&node.id]) {
                return Err(EngineError::UnreachableNode(node.id.clone()));
            }
        }

        Ok(ExecutionGraph { graph, index_map, entry_nodes, topo_order })
    }

    #[allow(dead_code)]
    pub fn successors(&self, node_id: &str) -> Vec<String> {
        match self.index_map.get(node_id) {
            None => vec![],
            Some(&idx) => self.graph
                .neighbors_directed(idx, petgraph::Direction::Outgoing)
                .map(|n| self.graph[n].clone())
                .collect(),
        }
    }

    /// Returns the IDs of all nodes that have an edge pointing TO `node_id`.
    /// Used by the parallel executor to determine when all upstream dependencies
    /// of a node have completed before scheduling it.
    pub fn predecessors(&self, node_id: &str) -> Vec<String> {
        match self.index_map.get(node_id) {
            None => vec![],
            Some(&idx) => self.graph
                .neighbors_directed(idx, petgraph::Direction::Incoming)
                .map(|n| self.graph[n].clone())
                .collect(),
        }
    }

    /// Returns the `EdgeMeta` for every edge from `from` to `to`, a workflow can
    /// have more than one edge between the same node pair (e.g. a Switch node's
    /// `case_1` and `default` ports both wired to the same downstream node).
    /// `petgraph::Graph` permits such parallel edges; a single-edge lookup via
    /// `find_edge` returns only one of them and can silently miss a sibling edge's
    /// `on_failure` (see `find_failure_route`'s use of this).
    /// Empty `Vec` (not `None`) when `from`/`to` don't exist or aren't connected.
    pub fn edge_meta(&self, from: &str, to: &str) -> Vec<&EdgeMeta> {
        let (from_idx, to_idx) = match (self.index_map.get(from), self.index_map.get(to)) {
            (Some(f), Some(t)) => (*f, *t),
            _ => return Vec::new(),
        };
        self.graph
            .edges_connecting(from_idx, to_idx)
            .map(|edge_ref| edge_ref.weight())
            .collect()
    }

    fn reachable_nodes(
        graph: &DiGraph<(), ()>,
        index_map: &HashMap<String, NodeIndex>,
        entry_nodes: &[String],
    ) -> HashSet<NodeIndex> {
        let mut reachable = HashSet::new();
        for entry in entry_nodes {
            let mut bfs = Bfs::new(graph, index_map[entry]);
            while let Some(nx) = bfs.next(graph) {
                reachable.insert(nx);
            }
        }
        reachable
    }

    fn find_cycle_node(
        graph: &DiGraph<String, EdgeMeta>,
        index_map: &HashMap<String, NodeIndex>,
    ) -> String {
        for (id, &idx) in index_map {
            let neighbors: Vec<NodeIndex> = graph
                .neighbors_directed(idx, petgraph::Direction::Outgoing)
                .collect();
            for neighbor in neighbors {
                if petgraph::algo::has_path_connecting(graph, neighbor, idx, None) {
                    return id.clone();
                }
            }
        }
        "unknown".to_string()
    }
}

/// Rejects any input port fed by more than one edge unless its node type declares
/// that port [`PortArity::Multi`].
///
/// Edges into nodes whose type is not registered, or that reference a node that does
/// not exist, are skipped here; the executor and [`ExecutionGraph::build`] report
/// those. The first violation in edge order is returned, so the error is stable.
pub fn validate_port_arity(workflow: &Workflow, registry: &NodeRegistry) -> Result<(), EngineError> {
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for edge in &workflow.edges {
        *counts.entry((edge.to_node.as_str(), edge.to_port.as_str())).or_insert(0) += 1;
    }

    let nodes: HashMap<&str, &WorkflowNode> =
        workflow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut checked: HashSet<(&str, &str)> = HashSet::new();

    for edge in &workflow.edges {
        let key = (edge.to_node.as_str(), edge.to_port.as_str());
        let count = counts[&key];
        if count < 2 || !checked.insert(key) {
            continue;
        }
        let Some(node_def) = nodes.get(key.0) else { continue };
        let Some(node) = registry.get(&node_def.node_type_id) else { continue };
        let ports = if node.is_dynamic_ports() {
            node.ports_from_config(&node_def.config).unwrap_or_else(|| node.ports())
        } else {
            node.ports()
        };
        let is_multi = ports
            .inputs
            .iter()
            .any(|p| p.id == key.1 && p.arity == PortArity::Multi);
        if !is_multi {
            return Err(EngineError::PortArityViolation {
                node_id: key.0.to_string(),
                port_id: key.1.to_string(),
                count,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::CURRENT_VERSION;
    use crate::model::{NodeType, Workflow, WorkflowEdge, WorkflowNode};

    fn test_node(id: &str) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            node_type_id: "instant_test".to_string(),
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

    fn test_edge(id: &str, from: &str, to: &str, on_failure: Option<&str>) -> WorkflowEdge {
        WorkflowEdge {
            id: id.to_string(),
            from_node: from.to_string(),
            from_port: "output".to_string(),
            to_node: to.to_string(),
            to_port: "input".to_string(),
            condition: None,
            on_success: None,
            on_failure: on_failure.map(|s| s.to_string()),
        }
    }

    fn test_workflow(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> Workflow {
        Workflow {
            annotations: vec![],
            schema_version: CURRENT_VERSION.to_string(),
            id: "wf_test".to_string(),
            name: "Test".to_string(),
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

    #[test]
    fn on_failure_target_runs_after_its_source_in_topological_order() {
        let wf = test_workflow(
            vec![test_node("r"), test_node("a"), test_node("b")],
            vec![test_edge("e1", "a", "b", Some("r"))],
        );
        let g = ExecutionGraph::build(&wf).expect("graph should build");
        let pos = |id: &str| g.topo_order.iter().position(|n| n == id).unwrap();
        assert!(pos("a") < pos("r"));
    }

    #[test]
    fn node_reached_only_by_on_failure_is_not_an_entry_node() {
        let wf = test_workflow(
            vec![test_node("recovery"), test_node("a"), test_node("b")],
            vec![test_edge("e1", "a", "b", Some("recovery"))],
        );
        let g = ExecutionGraph::build(&wf).expect("graph should build");
        assert_eq!(g.entry_nodes, vec!["a".to_string()]);
    }

    #[test]
    fn on_failure_pointing_back_at_an_ancestor_is_a_cycle() {
        let wf = test_workflow(
            vec![test_node("s"), test_node("a"), test_node("b"), test_node("c")],
            vec![
                test_edge("e0", "s", "a", None),
                test_edge("e1", "a", "b", None),
                test_edge("e2", "b", "c", Some("a")),
            ],
        );
        assert!(matches!(ExecutionGraph::build(&wf), Err(EngineError::CycleDetected(_))));
    }

    #[test]
    fn two_nodes_with_one_id_are_rejected() {
        let wf = test_workflow(
            vec![test_node("a"), test_node("b"), test_node("a")],
            vec![test_edge("e0", "a", "b", None)],
        );
        match ExecutionGraph::build(&wf) {
            Err(EngineError::DuplicateNodeId(id)) => assert_eq!(id, "a"),
            other => panic!("expected DuplicateNodeId, got {:?}", other.map(|_| ())),
        }
    }

    #[test]
    fn edge_meta_normal_single_edge() {
        let wf = test_workflow(
            vec![test_node("a"), test_node("b")],
            vec![test_edge("e1", "a", "b", None)],
        );
        let g = ExecutionGraph::build(&wf).expect("graph should build");
        let metas = g.edge_meta("a", "b");
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].edge_id, "e1");
    }

    #[test]
    fn edge_meta_no_matching_edge_returns_empty_vec() {
        let wf = test_workflow(
            vec![test_node("a"), test_node("b")],
            vec![test_edge("e1", "a", "b", None)],
        );
        let g = ExecutionGraph::build(&wf).expect("graph should build");
        assert!(g.edge_meta("b", "a").is_empty(), "reverse direction has no edge");
        assert!(g.edge_meta("a", "nope").is_empty(), "unknown target node");
        assert!(g.edge_meta("nope", "a").is_empty(), "unknown source node");
    }

    // two edges between the same (from, to) pair must BOTH be returned by edge_meta, not just whichever one an internal
    // find_edge()-style single lookup happened to pick.
    #[test]
    fn edge_meta_returns_all_parallel_edges_between_same_pair() {
        let wf = test_workflow(
            vec![test_node("a"), test_node("b"), test_node("rec1"), test_node("rec2")],
            vec![
                test_edge("e1", "a", "b", Some("rec1")),
                test_edge("e2", "a", "b", Some("rec2")),
            ],
        );
        let g = ExecutionGraph::build(&wf).expect("graph should build");
        let metas = g.edge_meta("a", "b");
        assert_eq!(metas.len(), 2, "both parallel edges must be returned");
        let failures: HashSet<String> = metas
            .iter()
            .filter_map(|m| m.on_failure.clone())
            .collect();
        assert!(failures.contains("rec1"));
        assert!(failures.contains("rec2"));
    }

    struct ArityTestNode {
        type_id: &'static str,
        multi: bool,
        dynamic: bool,
    }

    #[async_trait::async_trait]
    impl crate::node::Node for ArityTestNode {
        fn type_id(&self) -> &'static str { self.type_id }
        fn display_name(&self) -> &'static str { "Arity Test" }
        fn node_type(&self) -> NodeType { NodeType::Utility }
        fn version(&self) -> &'static str { "1.0.0" }
        fn input_schema(&self) -> serde_json::Value { serde_json::json!({}) }
        fn output_schema(&self) -> serde_json::Value { serde_json::json!({}) }
        fn ports(&self) -> crate::node::NodePorts {
            let mut ports = crate::node::NodePorts::default();
            if self.multi {
                ports.inputs[0].arity = PortArity::Multi;
            }
            ports
        }
        fn is_dynamic_ports(&self) -> bool { self.dynamic }
        fn ports_from_config(&self, config: &serde_json::Value) -> Option<crate::node::NodePorts> {
            let mut ports = crate::node::NodePorts::default();
            if config["multi"].as_bool() == Some(true) {
                ports.inputs[0].arity = PortArity::Multi;
            }
            Some(ports)
        }
        async fn execute(&self, _: crate::model::NodeInput) -> crate::model::NodeOutput {
            crate::model::NodeOutput::success(serde_json::json!({}))
        }
    }

    fn arity_registry() -> NodeRegistry {
        let mut registry = NodeRegistry::new();
        registry.register(std::sync::Arc::new(ArityTestNode { type_id: "single_in", multi: false, dynamic: false }));
        registry.register(std::sync::Arc::new(ArityTestNode { type_id: "multi_in", multi: true, dynamic: false }));
        registry.register(std::sync::Arc::new(ArityTestNode { type_id: "dynamic_in", multi: false, dynamic: true }));
        registry
    }

    fn typed_node(id: &str, type_id: &str, config: serde_json::Value) -> WorkflowNode {
        let mut node = test_node(id);
        node.node_type_id = type_id.to_string();
        node.config = config;
        node
    }

    fn two_sources_into(target: WorkflowNode) -> Workflow {
        test_workflow(
            vec![
                typed_node("a", "single_in", serde_json::json!({})),
                typed_node("b", "single_in", serde_json::json!({})),
                target,
            ],
            vec![test_edge("e1", "a", "c", None), test_edge("e2", "b", "c", None)],
        )
    }

    #[test]
    fn arity_two_wires_into_single_port_is_rejected() {
        let wf = two_sources_into(typed_node("c", "single_in", serde_json::json!({})));
        match validate_port_arity(&wf, &arity_registry()) {
            Err(EngineError::PortArityViolation { node_id, port_id, count }) => {
                assert_eq!((node_id.as_str(), port_id.as_str(), count), ("c", "input", 2));
            }
            other => panic!("expected PortArityViolation, got {other:?}"),
        }
    }

    #[test]
    fn arity_multi_port_accepts_many_wires() {
        let wf = two_sources_into(typed_node("c", "multi_in", serde_json::json!({})));
        assert!(validate_port_arity(&wf, &arity_registry()).is_ok());
    }

    #[test]
    fn arity_fan_out_from_one_output_is_accepted() {
        let wf = test_workflow(
            vec![
                typed_node("a", "single_in", serde_json::json!({})),
                typed_node("b", "single_in", serde_json::json!({})),
                typed_node("c", "single_in", serde_json::json!({})),
            ],
            vec![test_edge("e1", "a", "b", None), test_edge("e2", "a", "c", None)],
        );
        assert!(validate_port_arity(&wf, &arity_registry()).is_ok());
    }

    #[test]
    fn arity_dynamic_port_node_follows_its_config() {
        let registry = arity_registry();
        let multi = two_sources_into(typed_node("c", "dynamic_in", serde_json::json!({ "multi": true })));
        assert!(validate_port_arity(&multi, &registry).is_ok());

        let single = two_sources_into(typed_node("c", "dynamic_in", serde_json::json!({ "multi": false })));
        assert!(matches!(
            validate_port_arity(&single, &registry),
            Err(EngineError::PortArityViolation { count: 2, .. })
        ));
    }

    #[test]
    fn arity_check_skips_unregistered_node_types() {
        let wf = two_sources_into(typed_node("c", "not_registered", serde_json::json!({})));
        assert!(validate_port_arity(&wf, &arity_registry()).is_ok());
    }
}
