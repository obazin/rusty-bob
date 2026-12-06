//! The dependency graphs as data: the file graph with coupling flags, and the
//! graph of files importing external packages, both with layout positions.

use std::collections::HashMap;

use serde::Serialize;

use crate::algorithms::{Position, spring_layout, strongly_connected_components};
use crate::dependency::{Dependency, DependencyKind};
use crate::resolution::ExternalImport;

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
    let index_of: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let mut pairs: Vec<(usize, usize)> = dependencies
        .iter()
        .filter(|dependency| dependency.kind.is_static())
        .map(|dependency| {
            (
                index_of[dependency.source.as_str()],
                index_of[dependency.target.as_str()],
            )
        })
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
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

/// Files of the tree and the external packages they import.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExternalGraph {
    pub nodes: Vec<ExternalNode>,
    pub edges: Vec<ExternalEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExternalNode {
    /// A file path relative to the analysed root, or a top-level package name.
    pub name: String,
    pub kind: ExternalNodeKind,
    pub position: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalNodeKind {
    File,
    Package,
}

/// A file importing a package: `source` is a file node, `target` a package
/// node, both indices of [`ExternalGraph::nodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalEdge {
    pub source: usize,
    pub target: usize,
    /// Imports of the package by the file collapsed into this edge.
    pub import_count: usize,
}

/// Builds the bipartite graph of files and the external packages they import,
/// laid out with a seeded spring layout.
///
/// Nodes appear in first-seen order, each file before the package it imports.
/// A file and a package with the same name stay two nodes. Repeated
/// `(file, package)` pairs collapse into one edge counting its imports.
pub fn external_graph<'a>(external_imports: &'a [ExternalImport], seed: u64) -> ExternalGraph {
    let mut indices: HashMap<(ExternalNodeKind, &str), usize> = HashMap::new();
    let mut keys: Vec<(ExternalNodeKind, &str)> = Vec::new();
    let mut index_of = |key: (ExternalNodeKind, &'a str)| -> usize {
        *indices.entry(key).or_insert_with(|| {
            keys.push(key);
            keys.len() - 1
        })
    };
    let mut edges: Vec<ExternalEdge> = Vec::new();
    let mut edge_positions: HashMap<(usize, usize), usize> = HashMap::new();
    for import in external_imports {
        let source = index_of((ExternalNodeKind::File, &import.source));
        let target = index_of((ExternalNodeKind::Package, &import.package));
        match edge_positions.get(&(source, target)) {
            Some(&position) => edges[position].import_count += 1,
            None => {
                edge_positions.insert((source, target), edges.len());
                edges.push(ExternalEdge {
                    source,
                    target,
                    import_count: 1,
                });
            }
        }
    }

    let pairs: Vec<(usize, usize)> = edges
        .iter()
        .map(|edge| (edge.source, edge.target))
        .collect();
    let positions = spring_layout(keys.len(), &pairs, seed);
    let nodes = keys
        .into_iter()
        .zip(positions)
        .map(|((kind, name), position)| ExternalNode {
            name: name.to_owned(),
            kind,
            position,
        })
        .collect();
    ExternalGraph { nodes, edges }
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

    fn external(source: &str, package: &str) -> ExternalImport {
        ExternalImport {
            source: source.to_owned(),
            package: package.to_owned(),
            text: package.to_owned(),
            kind: DependencyKind::Import,
        }
    }

    #[test]
    fn external_graph_links_files_to_packages() {
        let imports = [
            external("a.py", "requests"),
            external("a.py", "requests"),
            external("b.py", "requests"),
            external("b.py", "a.py"),
        ];
        let graph = external_graph(&imports, 0);
        let nodes: Vec<(&str, ExternalNodeKind)> = graph
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.kind))
            .collect();
        assert_eq!(
            nodes,
            [
                ("a.py", ExternalNodeKind::File),
                ("requests", ExternalNodeKind::Package),
                ("b.py", ExternalNodeKind::File),
                ("a.py", ExternalNodeKind::Package),
            ]
        );
        assert_eq!(
            graph.edges,
            [
                ExternalEdge {
                    source: 0,
                    target: 1,
                    import_count: 2
                },
                ExternalEdge {
                    source: 2,
                    target: 1,
                    import_count: 1
                },
                ExternalEdge {
                    source: 2,
                    target: 3,
                    import_count: 1
                },
            ]
        );
        assert_eq!(graph, external_graph(&imports, 0));
    }

    #[test]
    fn no_external_imports_give_an_empty_external_graph() {
        let graph = external_graph(&[], 0);
        assert!(graph.nodes.is_empty() && graph.edges.is_empty());
    }

    #[test]
    fn dynamic_imports_are_edges_but_not_coupling() {
        let dependencies = [
            Dependency::new("router", "page", DependencyKind::DynamicImport),
            Dependency::new("page", "router", DependencyKind::Import),
        ];
        let graph = dependency_graph(&dependencies, 0);
        assert_eq!(graph.edges.len(), 2);
        assert!(graph.nodes.iter().all(|node| !node.tightly_coupled));
    }

    #[test]
    fn empty_input_gives_an_empty_graph() {
        let graph = dependency_graph(&[], 0);
        assert!(graph.nodes.is_empty() && graph.edges.is_empty());
    }
}
