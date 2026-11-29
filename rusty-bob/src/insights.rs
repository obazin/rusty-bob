//! Insights from combining the dependency graph with change history:
//! hotspots (depended on and frequently changed) and hidden coupling
//! (changed together without depending on each other).

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::commits::{FileChange, co_occurrence, keep_existing, without_large_commits};
use crate::resolution::Resolution;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsightOptions {
    /// Pairs changed together in fewer commits are not reported as coupled.
    pub minimum_co_changes: usize,
    /// Commits listing more files are ignored when counting co-changes.
    pub maximum_files_per_commit: usize,
}

impl Default for InsightOptions {
    fn default() -> Self {
        Self {
            minimum_co_changes: 3,
            maximum_files_per_commit: 50,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Insights {
    /// Most risky first.
    pub hotspots: Vec<Hotspot>,
    /// Most often changed together first.
    pub hidden_couplings: Vec<HiddenCoupling>,
    /// Commits touching at least one source file of the tree.
    pub commit_count: usize,
    /// Of those, commits left out of co-change counting for their size.
    pub large_commit_count: usize,
}

/// A file both depended on and frequently changed: every change risks
/// rippling to its dependents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hotspot {
    pub path: String,
    /// Distinct files depending on it.
    pub incoming: usize,
    /// Distinct files it depends on.
    pub outgoing: usize,
    /// Commits that changed it.
    pub changes: usize,
    /// `incoming × changes`.
    pub score: usize,
}

/// Two files changed together repeatedly although neither depends on the
/// other: knowledge they share is not visible in the code structure.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HiddenCoupling {
    /// The alphabetically smaller path of the pair.
    pub first: String,
    pub second: String,
    pub co_changes: usize,
    /// `co_changes` over the changes of the less changed file: 1.0 means it
    /// never changed without the other.
    pub strength: f64,
}

/// Combines resolved dependencies with change history.
///
/// `source_files` are the analysed files of the tree; changes to any other
/// path (deleted or renamed files, assets, configuration) are ignored. Paths
/// in `changes` must be relative to the same root as the dependencies.
pub fn insights(
    resolution: &Resolution,
    source_files: &[String],
    changes: &[FileChange],
    options: &InsightOptions,
) -> Insights {
    let source_changes = keep_existing(changes, source_files.iter().map(String::as_str));
    // Commit size is judged on everything the commit touched, not only source files.
    let small_commits: HashSet<String> =
        without_large_commits(changes, options.maximum_files_per_commit)
            .into_iter()
            .map(|change| change.commit)
            .collect();
    let commits: HashSet<&str> = source_changes
        .iter()
        .map(|change| change.commit.as_str())
        .collect();
    let small_source_changes: Vec<FileChange> = source_changes
        .iter()
        .filter(|change| small_commits.contains(&change.commit))
        .cloned()
        .collect();

    let mut incoming: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut outgoing: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut linked: HashSet<(&str, &str)> = HashSet::new();
    for dependency in &resolution.dependencies {
        let (source, target) = (dependency.source.as_str(), dependency.target.as_str());
        incoming.entry(target).or_default().insert(source);
        outgoing.entry(source).or_default().insert(target);
        linked.insert((source.min(target), source.max(target)));
    }

    let change_counts = count_changes(&source_changes);
    let mut hotspots: Vec<Hotspot> = change_counts
        .iter()
        .filter_map(|(&path, &changes)| {
            let incoming = incoming.get(path).map_or(0, HashSet::len);
            (incoming > 0).then(|| Hotspot {
                path: path.to_owned(),
                incoming,
                outgoing: outgoing.get(path).map_or(0, HashSet::len),
                changes,
                score: incoming * changes,
            })
        })
        .collect();
    hotspots.sort_by(|first, second| {
        second
            .score
            .cmp(&first.score)
            .then_with(|| first.path.cmp(&second.path))
    });

    let small_change_counts = count_changes(&small_source_changes);
    let mut hidden_couplings: Vec<HiddenCoupling> = co_occurrence(&small_source_changes)
        .into_iter()
        .filter(|pair| {
            pair.weight >= options.minimum_co_changes
                && !linked.contains(&(pair.first.as_str(), pair.second.as_str()))
        })
        .map(|pair| {
            let least_changed = small_change_counts[pair.first.as_str()]
                .min(small_change_counts[pair.second.as_str()]);
            HiddenCoupling {
                strength: pair.weight as f64 / least_changed as f64,
                co_changes: pair.weight,
                first: pair.first,
                second: pair.second,
            }
        })
        .collect();
    hidden_couplings.sort_by(|first, second| {
        second
            .co_changes
            .cmp(&first.co_changes)
            .then_with(|| second.strength.total_cmp(&first.strength))
            .then_with(|| (&first.first, &first.second).cmp(&(&second.first, &second.second)))
    });

    Insights {
        hotspots,
        hidden_couplings,
        commit_count: commits.len(),
        large_commit_count: commits
            .iter()
            .filter(|commit| !small_commits.contains(**commit))
            .count(),
    }
}

/// Commits per file (a file listed twice in one commit counts once).
fn count_changes(changes: &[FileChange]) -> HashMap<&str, usize> {
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for change in changes {
        if seen.insert((change.commit.as_str(), change.path.as_str())) {
            *counts.entry(change.path.as_str()).or_default() += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dependency::{Dependency, DependencyKind};

    fn change(commit: &str, path: &str) -> FileChange {
        FileChange {
            commit: commit.to_owned(),
            path: path.to_owned(),
        }
    }

    fn history(commits: &[(&str, &[&str])]) -> Vec<FileChange> {
        commits
            .iter()
            .flat_map(|(commit, paths)| paths.iter().map(move |path| change(commit, path)))
            .collect()
    }

    fn source_files() -> Vec<String> {
        ["core.rs", "a.rs", "b.rs", "app.rs"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn resolution() -> Resolution {
        Resolution {
            dependencies: vec![
                Dependency::new("a.rs", "core.rs", DependencyKind::Use),
                Dependency::new("b.rs", "core.rs", DependencyKind::Use),
                Dependency::new("app.rs", "core.rs", DependencyKind::Use),
                Dependency::new("app.rs", "a.rs", DependencyKind::Use),
                Dependency::new("app.rs", "a.rs", DependencyKind::TypeUsage),
            ],
            ..Resolution::default()
        }
    }

    #[test]
    fn hotspots_weigh_dependents_by_changes() {
        let changes = history(&[
            ("1", &["core.rs", "a.rs"]),
            ("2", &["core.rs"]),
            ("3", &["a.rs", "app.rs"]),
            ("4", &["a.rs", "deleted.rs"]),
        ]);
        let insights = insights(
            &resolution(),
            &source_files(),
            &changes,
            &InsightOptions::default(),
        );
        let hotspots: Vec<(&str, usize, usize, usize)> = insights
            .hotspots
            .iter()
            .map(|hotspot| {
                (
                    hotspot.path.as_str(),
                    hotspot.incoming,
                    hotspot.changes,
                    hotspot.score,
                )
            })
            .collect();
        // `core.rs`: 3 dependents × 2 changes; `a.rs`: 1 dependent × 3 changes. `app.rs` has no dependents.
        assert_eq!(hotspots, [("core.rs", 3, 2, 6), ("a.rs", 1, 3, 3)]);
        assert_eq!(insights.commit_count, 4);
    }

    #[test]
    fn hidden_coupling_ignores_linked_files_large_commits_and_deleted_files() {
        let mut commits: Vec<(String, Vec<&str>)> = Vec::new();
        for index in 0..3 {
            // `a.rs` and `b.rs` change together without depending on each other.
            commits.push((format!("pair{index}"), vec!["a.rs", "b.rs", "gone.rs"]));
            // `app.rs` and `a.rs` change together, but `app.rs` depends on `a.rs`.
            commits.push((format!("linked{index}"), vec!["app.rs", "a.rs"]));
        }
        commits.push(("alone".to_owned(), vec!["b.rs"]));
        let mut reformat: Vec<&str> = vec!["core.rs", "app.rs"];
        reformat.extend(std::iter::repeat_n("asset.png", 60));
        commits.push(("reformat".to_owned(), reformat));
        let changes: Vec<FileChange> = commits
            .iter()
            .flat_map(|(commit, paths)| paths.iter().map(move |path| change(commit, path)))
            .collect();

        let insights = insights(
            &resolution(),
            &source_files(),
            &changes,
            &InsightOptions::default(),
        );
        assert_eq!(
            insights.hidden_couplings,
            [HiddenCoupling {
                first: "a.rs".to_owned(),
                second: "b.rs".to_owned(),
                co_changes: 3,
                // `b.rs` changed 4 times, 3 of them with `a.rs`.
                strength: 0.75,
            }]
        );
        assert_eq!(insights.large_commit_count, 1);
    }

    #[test]
    fn empty_history_gives_no_insights() {
        let insights = insights(
            &resolution(),
            &source_files(),
            &[],
            &InsightOptions::default(),
        );
        assert!(insights.hotspots.is_empty() && insights.hidden_couplings.is_empty());
        assert_eq!(insights.commit_count, 0);
    }
}
