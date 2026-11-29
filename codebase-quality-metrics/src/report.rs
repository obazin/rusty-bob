//! Coupling report: incoming/outgoing dependency counts, their statistics, and cycles.

use std::collections::HashMap;

use serde::Serialize;

use crate::algorithms::simple_cycles;
use crate::dependency::Dependency;
use crate::graph::Interner;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DependenciesReport {
    pub statistics: StatisticsGroup,
    pub outgoing_dependencies: Vec<DependencyScore>,
    pub incoming_dependencies: Vec<DependencyScore>,
    /// Elementary cycles of two or more nodes, each starting at its
    /// alphabetically smallest member, sorted.
    pub circular_dependencies: Vec<Vec<String>>,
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

pub fn create_report(dependencies: &[Dependency]) -> DependenciesReport {
    let outgoing_dependencies = ranked_counts(
        dependencies
            .iter()
            .map(|dependency| dependency.source.as_str()),
        Direction::Outgoing,
    );
    let incoming_dependencies = ranked_counts(
        dependencies
            .iter()
            .map(|dependency| dependency.target.as_str()),
        Direction::Incoming,
    );
    DependenciesReport {
        statistics: StatisticsGroup {
            incoming: DependencyStatistics::from_scores(&incoming_dependencies),
            outgoing: DependencyStatistics::from_scores(&outgoing_dependencies),
        },
        outgoing_dependencies,
        incoming_dependencies,
        circular_dependencies: circular_dependencies(dependencies),
    }
}

/// Occurrences per item, most frequent first, ties broken by name.
/// Duplicate and self-referencing dependencies count, like SQL `COUNT(*)`.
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

fn circular_dependencies(dependencies: &[Dependency]) -> Vec<Vec<String>> {
    let mut interner = Interner::default();
    let edges: Vec<(usize, usize)> = dependencies
        .iter()
        .map(|dependency| {
            (
                interner.index_of(&dependency.source),
                interner.index_of(&dependency.target),
            )
        })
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
    use crate::dependency::DependencyKind;

    fn dependencies(edges: &[(&str, &str)]) -> Vec<Dependency> {
        edges
            .iter()
            .map(|&(source, target)| Dependency::new(source, target, DependencyKind::Import))
            .collect()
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
        let report = create_report(&[]);
        assert_eq!(report.statistics.incoming, None);
        assert_eq!(report.statistics.outgoing, None);
        assert!(report.outgoing_dependencies.is_empty());
        assert!(report.incoming_dependencies.is_empty());
        assert!(report.circular_dependencies.is_empty());
    }

    #[test]
    fn cycles_start_at_their_smallest_name() {
        let report = create_report(&dependencies(&[("z", "m"), ("m", "b"), ("b", "z")]));
        assert_eq!(report.circular_dependencies, [["b", "z", "m"]]);
    }
}
