//! Pure functions measuring coupling and change history in a codebase.
//!
//! Nothing here touches the filesystem, the network or a clock: callers pass
//! source code as bytes and git history as text, and get plain data back.
//!
//! - [`analyze_file`] records a file's imports, declared types and type usages with tree-sitter.
//! - [`resolve_dependencies`] turns those into file-to-file dependencies, plus external and unresolved imports;
//!   [`parse_typescript_config`] and [`path_aliases`] turn `tsconfig.json` files into the aliases it needs,
//!   [`parse_cargo_manifest`] turns `Cargo.toml` files into crate names.
//! - [`create_report`] ranks files by incoming/outgoing dependencies, finds cycles and lists external packages.
//! - [`dependency_graph`] gives the file graph with coupling flags and a seeded layout.
//! - [`commits`] measures change frequency and co-change from `git log`.
//! - [`insights`] combines both: hotspots and hidden coupling.

mod algorithms;
mod analysis;
pub mod commits;
mod dependency;
mod graph;
mod insights;
mod language;
mod report;
mod resolution;

pub use algorithms::{Position, simple_cycles, spring_layout, strongly_connected_components};
pub use analysis::{FileAnalysis, Import, ImportPath, TypeUsage};
pub use dependency::{Dependency, DependencyKind};
pub use graph::{DependencyGraph, GraphEdge, GraphNode, dependency_graph};
pub use insights::{HiddenCoupling, Hotspot, InsightOptions, Insights, insights};
pub use language::{Language, analyze_file};
pub use report::{
    DependenciesReport, DependencyScore, DependencyStatistics, Direction, ExternalPackage,
    StatisticsGroup, create_report,
};
pub use resolution::{
    CargoManifestError, CargoPackage, ExternalImport, PathAliases, PathMapping, Resolution,
    ResolutionOptions, TypeScriptConfig, TypeScriptConfigError, UnresolvedImport,
    parse_cargo_manifest, parse_typescript_config, path_aliases, resolve_dependencies,
};
