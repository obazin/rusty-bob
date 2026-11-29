//! Pure functions measuring coupling and change history in a codebase.
//!
//! Nothing here touches the filesystem, the network or a clock: callers pass
//! source code as bytes and git history as text, and get plain data back.
//!
//! - [`extract_dependencies`] finds imports and type usages with tree-sitter.
//! - [`create_report`] ranks items by incoming/outgoing dependencies and finds cycles.
//! - [`dependency_graph`] gives the graph with coupling flags and a seeded layout.
//! - [`commits`] measures change frequency and co-change from `git log`.

mod algorithms;
pub mod commits;
mod dependency;
mod graph;
mod language;
mod report;

pub use algorithms::{Position, simple_cycles, spring_layout, strongly_connected_components};
pub use dependency::{Dependency, DependencyKind};
pub use graph::{DependencyGraph, GraphEdge, GraphNode, dependency_graph};
pub use language::{Language, extract_dependencies};
pub use report::{
    DependenciesReport, DependencyScore, DependencyStatistics, Direction, StatisticsGroup,
    create_report,
};
