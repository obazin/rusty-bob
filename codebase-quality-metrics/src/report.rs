//! Coupling report between files: incoming/outgoing dependency counts, their
//! statistics, cycles, and what the tree depends on outside itself.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::algorithms::simple_cycles;
use crate::graph::Interner;
use crate::resolution::{Resolution, UnresolvedImport};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DependenciesReport {
    pub statistics: StatisticsGroup,
    pub outgoing_dependencies: Vec<DependencyScore>,
    pub incoming_dependencies: Vec<DependencyScore>,
    /// Elementary cycles of two or more files, each starting at its
    /// alphabetically smallest member, sorted.
    pub circular_dependencies: Vec<Vec<String>>,
    /// Packages outside the tree, most widely imported first.
    pub external_packages: Vec<ExternalPackage>,
    /// Imports that look local but match no file: worth checking by hand.
    pub unresolved_imports: Vec<UnresolvedImport>,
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
    pub incoming: Option<DependencyStatistics>,
    /// `None` when there are no dependencies at all.
    pub outgoing: Option<DependencyStatistics>,
}

/// Summary of per-item dependency counts. Quartiles use linear interpolation,
/// like pandas' default `quantile`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DependencyStatistics {
    pub minimum: usize,
    pub maximum: usize,
    pub average: f64,
    pub first_quartile: f64,
    pub median: f64,
    pub third_quartile: f64,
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

/// Builds the report from resolved file-to-file dependencies.
///
/// A file depending on another through several imports or type usages counts
/// once: counts are numbers of distinct files.
pub fn create_report(resolution: &Resolution) -> DependenciesReport {
    let edges = distinct_edges(resolution);
    let outgoing_dependencies =
        ranked_counts(edges.iter().map(|(source, _)| *source), Direction::Outgoing);
    let incoming_dependencies =
        ranked_counts(edges.iter().map(|(_, target)| *target), Direction::Incoming);
    DependenciesReport {
        statistics: StatisticsGroup {
            incoming: DependencyStatistics::from_scores(&incoming_dependencies),
            outgoing: DependencyStatistics::from_scores(&outgoing_dependencies),
        },
        outgoing_dependencies,
        incoming_dependencies,
        circular_dependencies: circular_dependencies(&edges),
        external_packages: external_packages(resolution),
        unresolved_imports: resolution.unresolved_imports.clone(),
    }
}

/// `(source, target)` pairs in first-seen order, each once whatever its kinds.
fn distinct_edges(resolution: &Resolution) -> Vec<(&str, &str)> {
    let mut seen = HashSet::new();
    resolution
        .dependencies
        .iter()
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

impl DependencyStatistics {
    fn from_scores(scores: &[DependencyScore]) -> Option<Self> {
        let mut counts: Vec<usize> = scores.iter().map(|score| score.count).collect();
        counts.sort_unstable();
        let (&minimum, &maximum) = (counts.first()?, counts.last()?);
        Some(Self {
            minimum,
            maximum,
            average: counts.iter().sum::<usize>() as f64 / counts.len() as f64,
            first_quartile: quantile(&counts, 0.25),
            median: quantile(&counts, 0.5),
            third_quartile: quantile(&counts, 0.75),
        })
    }
}

/// Linear interpolation between closest ranks; `sorted` must be non-empty and ascending.
fn quantile(sorted: &[usize], fraction: f64) -> f64 {
    let position = (sorted.len() - 1) as f64 * fraction;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let weight = position - lower as f64;
    sorted[lower] as f64 + (sorted[upper] as f64 - sorted[lower] as f64) * weight
}

fn circular_dependencies(edges: &[(&str, &str)]) -> Vec<Vec<String>> {
    let mut interner = Interner::default();
    let edges: Vec<(usize, usize)> = edges
        .iter()
        .map(|(source, target)| (interner.index_of(source), interner.index_of(target)))
        .collect();
    let names = interner.into_names();
    let mut cycles: Vec<Vec<String>> = simple_cycles(names.len(), &edges)
        .into_iter()
        .filter(|cycle| cycle.len() > 1)
        .map(|cycle| {
            let mut named: Vec<String> =
                cycle.into_iter().map(|node| names[node].clone()).collect();
            let smallest = (0..named.len())
                .min_by(|&first, &second| named[first].cmp(&named[second]))
                .unwrap_or(0);
            named.rotate_left(smallest);
            named
        })
        .collect();
    cycles.sort();
    cycles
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
    fn statistics_match_the_original_pandas_output() {
        // Values captured by running the Python `create_recap` on the same edges.
        let report = create_report(&dependencies(&[
            ("a", "b"),
            ("b", "a"),
            ("a", "c"),
            ("c", "c"),
            ("d", "b"),
        ]));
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

        assert_eq!(report.circular_dependencies, [["a", "b"]]);
    }

    #[test]
    fn scores_are_ranked_by_count_then_name() {
        let report = create_report(&dependencies(&[
            ("a", "b"),
            ("b", "a"),
            ("a", "c"),
            ("c", "c"),
            ("d", "b"),
        ]));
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
        let report = create_report(&Resolution::default());
        assert_eq!(report.statistics.incoming, None);
        assert_eq!(report.statistics.outgoing, None);
        assert!(report.outgoing_dependencies.is_empty());
        assert!(report.incoming_dependencies.is_empty());
        assert!(report.circular_dependencies.is_empty());
        assert!(report.external_packages.is_empty());
    }

    #[test]
    fn several_links_between_two_files_count_once() {
        let mut resolution = dependencies(&[("a", "b"), ("a", "c")]);
        resolution
            .dependencies
            .push(Dependency::new("a", "b", DependencyKind::TypeUsage));
        let report = create_report(&resolution);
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
        let packages: Vec<(String, usize, usize)> = create_report(&resolution)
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
    fn cycles_start_at_their_smallest_name() {
        let report = create_report(&dependencies(&[("z", "m"), ("m", "b"), ("b", "z")]));
        assert_eq!(report.circular_dependencies, [["b", "z", "m"]]);
    }
}
