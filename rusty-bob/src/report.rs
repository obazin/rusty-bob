//! Report on a source tree: incoming/outgoing dependency counts and their
//! statistics, tightly coupled groups, what the tree depends on outside
//! itself, function complexity, and weak typing weighted by its dependents.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::algorithms::strongly_connected_components;
use crate::analysis::FileAnalysis;
use crate::complexity_report::{ComplexityReport, complexity_report};
use crate::component_report::{ComponentReport, component_report};
use crate::dead_files::{unreachable_files, unreferenced_files};
use crate::dependency::Dependency;
use crate::duplication_report::{DuplicationReport, duplication_report};
use crate::graph::Interner;
use crate::resolution::{Resolution, UnresolvedImport};
use crate::statistics::Statistics;
use crate::typing_report::{TypingReport, typing_report};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub statistics: StatisticsGroup,
    pub outgoing_dependencies: Vec<DependencyScore>,
    pub incoming_dependencies: Vec<DependencyScore>,
    /// Groups of files that all depend on each other, directly or through
    /// one another (strongly connected components). Groups that stay coupled
    /// without the module hierarchy come first, largest first.
    pub tightly_coupled_groups: Vec<CoupledGroup>,
    /// Packages outside the tree, most widely imported first.
    pub external_packages: Vec<ExternalPackage>,
    /// Imports that look local but match no file: worth checking by hand.
    pub unresolved_imports: Vec<UnresolvedImport>,
    /// Files no file depends on that are not entry points: dead code,
    /// unless something outside the conventions runs them.
    pub unreferenced_files: Vec<String>,
    /// Files only files outside every entry point's reach depend on.
    pub unreachable_files: Vec<String>,
    pub complexity: ComplexityReport,
    pub typing: TypingReport,
    pub components: ComponentReport,
    pub duplication: DuplicationReport,
}

/// Files caught in dependency cycles with each other: none can be understood,
/// tested or changed in isolation from the rest of the group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoupledGroup {
    /// Sorted.
    pub files: Vec<String>,
    /// Distinct file-to-file dependencies inside the group.
    pub dependency_count: usize,
    /// The groups that remain once dependencies between a module and its
    /// parent module are set aside (`lib.rs`/`mod.rs` and their submodules,
    /// a package's `__init__.py` or a directory's `index.ts` and the files
    /// beside it). Empty when the group only exists through that hierarchy,
    /// which is common and usually harmless in Rust.
    pub without_module_hierarchy: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalPackage {
    pub name: String,
    /// Number of distinct files importing it.
    pub file_count: usize,
    pub import_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatisticsGroup {
    /// `None` when there are no dependencies at all.
    pub incoming: Option<Statistics>,
    /// `None` when there are no dependencies at all.
    pub outgoing: Option<Statistics>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DependencyScore {
    pub item: String,
    pub count: usize,
    pub direction: Direction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Incoming,
    Outgoing,
}

/// Builds the report from resolved file-to-file dependencies and the
/// functions and signatures measured in each file.
///
/// A file depending on another through several imports or type usages counts
/// once: counts are numbers of distinct files.
pub fn create_report(resolution: &Resolution, analyses: &[FileAnalysis]) -> Report {
    let edges = distinct_edges(resolution);
    let outgoing_dependencies =
        ranked_counts(edges.iter().map(|(source, _)| *source), Direction::Outgoing);
    let incoming_dependencies =
        ranked_counts(edges.iter().map(|(_, target)| *target), Direction::Incoming);
    Report {
        statistics: StatisticsGroup {
            incoming: Statistics::from_values(
                incoming_dependencies.iter().map(|score| score.count),
            ),
            outgoing: Statistics::from_values(
                outgoing_dependencies.iter().map(|score| score.count),
            ),
        },
        outgoing_dependencies,
        incoming_dependencies,
        tightly_coupled_groups: tightly_coupled_groups(&static_edges(resolution)),
        external_packages: external_packages(resolution),
        unresolved_imports: resolution.unresolved_imports.clone(),
        unreferenced_files: unreferenced_files(resolution, analyses),
        unreachable_files: unreachable_files(resolution, analyses),
        complexity: complexity_report(analyses),
        typing: typing_report(resolution, analyses),
        components: component_report(resolution, analyses),
        duplication: duplication_report(analyses),
    }
}

/// `(source, target)` pairs in first-seen order, each once whatever its kinds.
fn distinct_edges(resolution: &Resolution) -> Vec<(&str, &str)> {
    distinct_edges_of(resolution.dependencies.iter())
}

/// [`distinct_edges`] without on-demand imports, which do not couple files into cycles.
fn static_edges(resolution: &Resolution) -> Vec<(&str, &str)> {
    distinct_edges_of(
        resolution
            .dependencies
            .iter()
            .filter(|dependency| dependency.kind.is_static()),
    )
}

fn distinct_edges_of<'a>(
    dependencies: impl Iterator<Item = &'a Dependency>,
) -> Vec<(&'a str, &'a str)> {
    let mut seen = HashSet::new();
    dependencies
        .map(|dependency| (dependency.source.as_str(), dependency.target.as_str()))
        .filter(|edge| seen.insert(*edge))
        .collect()
}

fn external_packages(resolution: &Resolution) -> Vec<ExternalPackage> {
    let mut importers: HashMap<&str, (HashSet<&str>, usize)> = HashMap::new();
    for import in &resolution.external_imports {
        let (files, imports) = importers.entry(import.package.as_str()).or_default();
        files.insert(import.source.as_str());
        *imports += 1;
    }
    let mut packages: Vec<ExternalPackage> = importers
        .into_iter()
        .map(|(name, (files, import_count))| ExternalPackage {
            name: name.to_owned(),
            file_count: files.len(),
            import_count,
        })
        .collect();
    packages.sort_by(|first, second| {
        second
            .file_count
            .cmp(&first.file_count)
            .then_with(|| second.import_count.cmp(&first.import_count))
            .then_with(|| first.name.cmp(&second.name))
    });
    packages
}

/// Occurrences per item, most frequent first, ties broken by name.
fn ranked_counts<'a>(
    items: impl Iterator<Item = &'a str>,
    direction: Direction,
) -> Vec<DependencyScore> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for item in items {
        *counts.entry(item).or_default() += 1;
    }
    let mut scores: Vec<DependencyScore> = counts
        .into_iter()
        .map(|(item, count)| DependencyScore {
            item: item.to_owned(),
            count,
            direction,
        })
        .collect();
    scores.sort_by(|first, second| {
        second
            .count
            .cmp(&first.count)
            .then_with(|| first.item.cmp(&second.item))
    });
    scores
}

fn tightly_coupled_groups(edges: &[(&str, &str)]) -> Vec<CoupledGroup> {
    let mut groups: Vec<CoupledGroup> = coupled_file_sets(edges)
        .into_iter()
        .map(|files| {
            let members: HashSet<&str> = files.iter().map(String::as_str).collect();
            let internal: Vec<(&str, &str)> = edges
                .iter()
                .copied()
                .filter(|(source, target)| members.contains(source) && members.contains(target))
                .collect();
            let structural: Vec<(&str, &str)> = internal
                .iter()
                .copied()
                .filter(|(source, target)| {
                    !is_parent_module(source, target) && !is_parent_module(target, source)
                })
                .collect();
            CoupledGroup {
                dependency_count: internal.len(),
                without_module_hierarchy: coupled_file_sets(&structural),
                files,
            }
        })
        .collect();
    // Groups with cycles beyond the module hierarchy first: those are the actionable ones.
    let structural_size =
        |group: &CoupledGroup| group.without_module_hierarchy.first().map_or(0, Vec::len);
    groups.sort_by(|first, second| {
        structural_size(second)
            .cmp(&structural_size(first))
            .then_with(|| second.files.len().cmp(&first.files.len()))
            .then_with(|| first.files.cmp(&second.files))
    });
    groups
}

/// Strongly connected components of more than one file, each sorted, largest first.
fn coupled_file_sets(edges: &[(&str, &str)]) -> Vec<Vec<String>> {
    let mut interner = Interner::default();
    let indexed: Vec<(usize, usize)> = edges
        .iter()
        .map(|(source, target)| (interner.index_of(source), interner.index_of(target)))
        .collect();
    let names = interner.into_names();
    let mut sets: Vec<Vec<String>> = strongly_connected_components(names.len(), &indexed)
        .into_iter()
        .filter(|component| component.len() > 1)
        .map(|component| {
            let mut files: Vec<String> = component
                .into_iter()
                .map(|node| names[node].clone())
                .collect();
            files.sort();
            files
        })
        .collect();
    sets.sort_by(|first, second| {
        second
            .len()
            .cmp(&first.len())
            .then_with(|| first.cmp(second))
    });
    sets
}

/// Whether `parent` is the module file `child` sits under: `src/lib.rs` or
/// `src/main.rs` for `src/a.rs`, `src/a.rs` or `src/a/mod.rs` for
/// `src/a/b.rs`, `pkg/__init__.py` for `pkg/x.py`, `ui/index.ts` for `ui/button.ts`.
fn is_parent_module(parent: &str, child: &str) -> bool {
    parent != child
        && module_directory(parent) == crate::resolution::parent_directory(module_directory(child))
}

/// The directory a module's submodules live in: `src/a/mod.rs`, `src/lib.rs`,
/// `pkg/__init__.py` and `ui/index.ts` → their own directory; `src/a/b.rs` → `src/a/b`.
fn module_directory(path: &str) -> &str {
    let (directory, file_name) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    if matches!(stem, "mod" | "lib" | "main" | "__init__" | "index") {
        directory
    } else {
        path.rsplit_once('.')
            .map_or(path, |(without_extension, _)| without_extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dependency::{Dependency, DependencyKind};
    use crate::resolution::ExternalImport;

    fn dependencies(edges: &[(&str, &str)]) -> Resolution {
        Resolution {
            dependencies: edges
                .iter()
                .map(|&(source, target)| Dependency::new(source, target, DependencyKind::Import))
                .collect(),
            ..Resolution::default()
        }
    }

    #[test]
    fn cycles_through_dynamic_imports_do_not_couple_files() {
        let resolution = Resolution {
            dependencies: vec![
                Dependency::new("router", "page", DependencyKind::DynamicImport),
                Dependency::new("page", "router", DependencyKind::Import),
                Dependency::new("a", "b", DependencyKind::Import),
                Dependency::new("b", "a", DependencyKind::DynamicImport),
                Dependency::new("b", "a", DependencyKind::Import),
            ],
            ..Resolution::default()
        };
        let report = create_report(&resolution, &[]);
        let groups: Vec<Vec<String>> = report
            .tightly_coupled_groups
            .into_iter()
            .map(|group| group.files)
            .collect();
        // `b` also imports `a` statically: that cycle stays.
        assert_eq!(groups, [vec!["a".to_owned(), "b".to_owned()]]);
        // Dynamic imports still count as dependencies.
        let incoming: Vec<(String, usize)> = report
            .incoming_dependencies
            .into_iter()
            .map(|score| (score.item, score.count))
            .collect();
        assert!(incoming.contains(&("page".to_owned(), 1)));
    }

    #[test]
    fn statistics_match_the_original_pandas_output() {
        // Values captured by running the Python `create_recap` on the same edges.
        let report = create_report(
            &dependencies(&[("a", "b"), ("b", "a"), ("a", "c"), ("c", "c"), ("d", "b")]),
            &[],
        );
        let incoming = report.statistics.incoming.expect("non-empty input");
        assert_eq!((incoming.minimum, incoming.maximum), (1, 2));
        assert!((incoming.average - 5.0 / 3.0).abs() < 1e-12);
        assert_eq!(
            (
                incoming.first_quartile,
                incoming.median,
                incoming.third_quartile
            ),
            (1.5, 2.0, 2.0)
        );

        let outgoing = report.statistics.outgoing.expect("non-empty input");
        assert_eq!((outgoing.minimum, outgoing.maximum), (1, 2));
        assert_eq!(outgoing.average, 1.25);
        assert_eq!(
            (
                outgoing.first_quartile,
                outgoing.median,
                outgoing.third_quartile
            ),
            (1.0, 1.0, 1.25)
        );

        assert_eq!(
            report.tightly_coupled_groups,
            [CoupledGroup {
                files: vec!["a".to_owned(), "b".to_owned()],
                dependency_count: 2,
                without_module_hierarchy: vec![vec!["a".to_owned(), "b".to_owned()]],
            }]
        );
    }

    #[test]
    fn scores_are_ranked_by_count_then_name() {
        let report = create_report(
            &dependencies(&[("a", "b"), ("b", "a"), ("a", "c"), ("c", "c"), ("d", "b")]),
            &[],
        );
        let outgoing: Vec<(&str, usize)> = report
            .outgoing_dependencies
            .iter()
            .map(|score| (score.item.as_str(), score.count))
            .collect();
        assert_eq!(outgoing, [("a", 2), ("b", 1), ("c", 1), ("d", 1)]);
        let incoming: Vec<(&str, usize)> = report
            .incoming_dependencies
            .iter()
            .map(|score| (score.item.as_str(), score.count))
            .collect();
        assert_eq!(incoming, [("b", 2), ("c", 2), ("a", 1)]);
        assert!(
            report
                .incoming_dependencies
                .iter()
                .all(|score| score.direction == Direction::Incoming)
        );
    }

    #[test]
    fn empty_input_does_not_panic() {
        let report = create_report(&Resolution::default(), &[]);
        assert_eq!(report.statistics.incoming, None);
        assert_eq!(report.statistics.outgoing, None);
        assert!(report.outgoing_dependencies.is_empty());
        assert!(report.incoming_dependencies.is_empty());
        assert!(report.tightly_coupled_groups.is_empty());
        assert!(report.external_packages.is_empty());
    }

    #[test]
    fn several_links_between_two_files_count_once() {
        let mut resolution = dependencies(&[("a", "b"), ("a", "c")]);
        resolution
            .dependencies
            .push(Dependency::new("a", "b", DependencyKind::TypeUsage));
        let report = create_report(&resolution, &[]);
        assert_eq!(report.outgoing_dependencies[0].count, 2);
        assert_eq!(report.incoming_dependencies[0].count, 1);
    }

    #[test]
    fn external_packages_are_ranked_by_importing_files() {
        let external = |source: &str, package: &str| ExternalImport {
            source: source.to_owned(),
            package: package.to_owned(),
            text: package.to_owned(),
            kind: DependencyKind::Import,
        };
        let resolution = Resolution {
            external_imports: vec![
                external("a", "std"),
                external("a", "std"),
                external("b", "serde"),
                external("c", "serde"),
                external("a", "anyhow"),
            ],
            ..Resolution::default()
        };
        let packages: Vec<(String, usize, usize)> = create_report(&resolution, &[])
            .external_packages
            .into_iter()
            .map(|package| (package.name, package.file_count, package.import_count))
            .collect();
        assert_eq!(
            packages,
            [
                ("serde".to_owned(), 2, 2),
                ("std".to_owned(), 1, 2),
                ("anyhow".to_owned(), 1, 1)
            ]
        );
    }

    #[test]
    fn groups_separate_module_hierarchy_from_real_cycles() {
        let report = create_report(
            &dependencies(&[
                // A crate root and its submodules use each other: hierarchy only.
                ("src/lib.rs", "src/board.rs"),
                ("src/board.rs", "src/lib.rs"),
                ("src/lib.rs", "src/protocol.rs"),
                ("src/protocol.rs", "src/lib.rs"),
                // Two sibling submodules depend on each other: a real cycle.
                ("src/net/client.rs", "src/net/server.rs"),
                ("src/net/server.rs", "src/net/client.rs"),
                ("src/net/mod.rs", "src/net/client.rs"),
                ("src/net/client.rs", "src/net/mod.rs"),
                // Python package and its module.
                ("pkg/__init__.py", "pkg/model.py"),
                ("pkg/model.py", "pkg/__init__.py"),
            ]),
            &[],
        );
        // (files, dependency count, groups without the module hierarchy).
        type GroupSummary<'a> = (Vec<&'a str>, usize, Vec<Vec<&'a str>>);
        let groups: Vec<GroupSummary> = report
            .tightly_coupled_groups
            .iter()
            .map(|group| {
                (
                    group.files.iter().map(String::as_str).collect(),
                    group.dependency_count,
                    group
                        .without_module_hierarchy
                        .iter()
                        .map(|files| files.iter().map(String::as_str).collect())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                (
                    vec!["src/net/client.rs", "src/net/mod.rs", "src/net/server.rs"],
                    4,
                    vec![vec!["src/net/client.rs", "src/net/server.rs"]]
                ),
                (
                    vec!["src/board.rs", "src/lib.rs", "src/protocol.rs"],
                    4,
                    vec![]
                ),
                (vec!["pkg/__init__.py", "pkg/model.py"], 2, vec![]),
            ]
        );
    }

    #[test]
    fn parent_modules_are_recognised_by_path() {
        assert!(is_parent_module("src/lib.rs", "src/a.rs"));
        assert!(is_parent_module("src/main.rs", "src/a/mod.rs"));
        assert!(is_parent_module("src/a.rs", "src/a/b.rs"));
        assert!(is_parent_module("src/a/mod.rs", "src/a/b.rs"));
        assert!(is_parent_module("ui/index.ts", "ui/button.ts"));
        assert!(!is_parent_module("src/a.rs", "src/b.rs"));
        assert!(!is_parent_module("src/lib.rs", "src/a/b.rs"));
        assert!(!is_parent_module("src/a/b.rs", "src/a.rs"));
    }
}
