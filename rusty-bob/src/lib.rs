//! Pure functions measuring coupling and change history in a codebase.
//!
//! Nothing here touches the filesystem, the network or a clock: callers pass
//! source code as bytes and git history as text, and get plain data back.
//!
//! - [`analyze_file`] records a file's imports, declarations, type usages, per-function complexity and signature typing with tree-sitter.
//! - [`resolve_dependencies`] turns those into file-to-file dependencies, plus external and unresolved imports;
//!   [`parse_typescript_config`] and [`path_aliases`] turn `tsconfig.json` files into the aliases it needs,
//!   [`parse_package_json`] turns `package.json` files into the packages of a JavaScript monorepo,
//!   [`parse_cargo_manifest`] turns `Cargo.toml` files into crate names.
//! - [`create_report`] ranks files by incoming/outgoing dependencies, finds tightly coupled groups, lists external
//!   packages, ranks functions and files by cyclomatic and cognitive complexity, and files by weak typing × dependents.
//! - [`dependency_graph`] gives the file graph with coupling flags and a seeded layout; [`external_graph`] gives the
//!   graph of files and the external packages they import.
//! - [`commits`] measures change frequency and co-change from `git log`.
//! - [`insights`] combines them with history: hotspots, complexity hotspots, typing hotspots and hidden coupling.

mod algorithms;
mod analysis;
pub mod commits;
mod complexity_report;
mod component_graph;
mod component_report;
mod dead_files;
mod dependency;
mod duplication_report;
mod graph;
mod insights;
mod language;
mod report;
mod resolution;
mod statistics;
mod typing_report;

pub use algorithms::{Position, simple_cycles, spring_layout, strongly_connected_components};
pub use analysis::{
    ComponentDefinition, ComponentUsage, EscapeHatch, FileAnalysis, Fingerprint, FunctionMetrics,
    Import, ImportPath, Language, TypeUsage, TypingMetrics, WeakSlot, Weakness,
};
pub use complexity_report::{
    ComplexityReport, FileComplexity, FunctionComplexity, complexity_report,
};
pub use component_graph::{ComponentEdge, ComponentGraph, ComponentNode, Layer, component_graph};
pub use component_report::{
    ComponentReport, ComponentUse, ExternalComponent, UnrenderedComponent, component_report,
};
pub use dead_files::{unreachable_files, unreferenced_files};
pub use dependency::{Dependency, DependencyKind};
pub use duplication_report::{DuplicateGroup, DuplicationReport, Occurrence, duplication_report};
pub use graph::{
    DependencyGraph, ExternalEdge, ExternalGraph, ExternalNode, ExternalNodeKind, GraphEdge,
    GraphNode, dependency_graph, external_graph,
};
pub use insights::{
    ComplexityHotspot, HiddenCoupling, Hotspot, InsightOptions, Insights, TypingHotspot, insights,
};
pub use language::analyze_file;
pub use report::{
    CoupledGroup, DependencyScore, Direction, ExternalPackage, Report, StatisticsGroup,
    create_report,
};
pub use resolution::{
    CargoManifestError, CargoPackage, ComponentTarget, EntryPoint, EntryPointKind, ExternalImport,
    NodePackage, PackageJsonError, PathAliases, PathMapping, RenderedComponent, Resolution,
    ResolutionOptions, TypeScriptConfig, TypeScriptConfigError, UnresolvedImport,
    parse_cargo_manifest, parse_package_json, parse_typescript_config, path_aliases,
    resolve_dependencies,
};
pub use statistics::Statistics;
pub use typing_report::{FileTyping, TypingReport, typing_report};
