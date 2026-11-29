//! The dependency graph as data: nodes, edges, coupling flags and layout positions.

use std::collections::HashMap;

use serde::Serialize;

use crate::algorithms::{Position, spring_layout, strongly_connected_components};
use crate::dependency::{Dependency, DependencyKind};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DependencyGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GraphNode {
    pub name: String,
    /// Member of a strongly connected component with more than one node.
    pub tightly_coupled: bool,
    pub position: Position,
}

/// A directed edge between two indices of [`DependencyGraph::nodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphEdge {
    pub source: usize,
    pub target: usize,
    pub kind: DependencyKind,
}

/// Builds the graph of `dependencies` and lays it out with a seeded spring layout.
///
/// Nodes appear in first-seen order. Repeated `(source, target)` pairs collapse
/// into one edge carrying the last kind seen, as a networkx `DiGraph` would.
pub fn dependency_graph(dependencies: &[Dependency], seed: u64) -> DependencyGraph {
    let mut interner = Interner::default();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut edge_positions: HashMap<(usize, usize), usize> = HashMap::new();
    for dependency in dependencies {
        let source = interner.index_of(&dependency.source);
        let target = interner.index_of(&dependency.target);
        match edge_positions.get(&(source, target)) {
            Some(&position) => edges[position].kind = dependency.kind,
            None => {
                edge_positions.insert((source, target), edges.len());
                edges.push(GraphEdge {
                    source,
                    target,
                    kind: dependency.kind,
                });
            }
        }
    }

    let names = interner.into_names();
    let pairs: Vec<(usize, usize)> = edges
        .iter()
        .map(|edge| (edge.source, edge.target))
        .collect();
    let mut tightly_coupled = vec![false; names.len()];
    for component in strongly_connected_components(names.len(), &pairs) {
        if component.len() > 1 {
            for node in component {
                tightly_coupled[node] = true;
            }
        }
    }
    let positions = spring_layout(names.len(), &pairs, seed);

    let nodes = names
        .into_iter()
        .zip(tightly_coupled)
        .zip(positions)
        .map(|((name, tightly_coupled), position)| GraphNode {
            name,
            tightly_coupled,
            position,
        })
        .collect();
    DependencyGraph { nodes, edges }
}

/// Assigns consecutive indices to names, in first-seen order.
#[derive(Default)]
pub(crate) struct Interner {
    indices: HashMap<String, usize>,
    names: Vec<String>,
}

impl Interner {
    pub(crate) fn index_of(&mut self, name: &str) -> usize {
        if let Some(&index) = self.indices.get(name) {
            return index;
        }
        let index = self.names.len();
        self.indices.insert(name.to_owned(), index);
        self.names.push(name.to_owned());
        index
    }

    pub(crate) fn into_names(self) -> Vec<String> {
        self.names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_edges_and_coupling() {
        let dependencies = [
            Dependency::new("a", "b", DependencyKind::Import),
            Dependency::new("b", "a", DependencyKind::Import),
            Dependency::new("a", "c", DependencyKind::Import),
            Dependency::new("c", "c", DependencyKind::TypeUsage),
            Dependency::new("a", "b", DependencyKind::Require),
        ];
        let graph = dependency_graph(&dependencies, 0);
        let nodes: Vec<(&str, bool)> = graph
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.tightly_coupled))
            .collect();
        assert_eq!(nodes, [("a", true), ("b", true), ("c", false)]);
        assert_eq!(
            graph.edges,
            [
                GraphEdge {
                    source: 0,
                    target: 1,
                    kind: DependencyKind::Require
                },
                GraphEdge {
                    source: 1,
                    target: 0,
                    kind: DependencyKind::Import
                },
                GraphEdge {
                    source: 0,
                    target: 2,
                    kind: DependencyKind::Import
                },
                GraphEdge {
                    source: 2,
                    target: 2,
                    kind: DependencyKind::TypeUsage
                },
            ]
        );
        assert_eq!(graph, dependency_graph(&dependencies, 0));
    }

    #[test]
    fn empty_input_gives_an_empty_graph() {
        let graph = dependency_graph(&[], 0);
        assert!(graph.nodes.is_empty() && graph.edges.is_empty());
    }
}
