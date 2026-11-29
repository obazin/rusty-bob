//! Change-history metrics from `git log`: how often files change, and which change together.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::algorithms::{Position, spring_layout};
use crate::graph::Interner;

/// The `git log` invocation whose output [`parse_git_log`] expects.
pub const GIT_LOG_COMMAND: &str = r#"git log --name-only --pretty=format:"commit %H""#;

/// One file touched by one commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub commit: String,
    pub path: String,
}

/// Parses the output of [`GIT_LOG_COMMAND`].
///
/// A header is exactly `commit ` followed by a 40- or 64-character hex hash
/// (SHA-1 or SHA-256 repositories); every other non-blank line is a path of the
/// current commit. Paths before the first header are ignored.
pub fn parse_git_log(log: &str) -> Vec<FileChange> {
    let mut changes = Vec::new();
    let mut current_commit: Option<&str> = None;
    for line in log.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(hash) = commit_hash(line) {
            current_commit = Some(hash);
        } else if let Some(commit) = current_commit {
            changes.push(FileChange {
                commit: commit.to_owned(),
                path: line.to_owned(),
            });
        }
    }
    changes
}

fn commit_hash(line: &str) -> Option<&str> {
    let hash = line.strip_prefix("commit ")?;
    let is_hash =
        matches!(hash.len(), 40 | 64) && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_hash.then_some(hash)
}

/// Files to leave out of change-history metrics: assets, lock files, configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeFilter {
    /// Case-insensitive path suffixes, e.g. `.png` or `.gitignore`.
    pub excluded_extensions: Vec<String>,
    /// Exact file names, matched against the last path component.
    pub excluded_file_names: Vec<String>,
}

impl Default for ChangeFilter {
    /// The exclusion lists of the original `network_graph.py` script.
    fn default() -> Self {
        let owned = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
        Self {
            excluded_extensions: owned(&[
                ".ico",
                ".png",
                ".svg",
                ".ttf",
                ".cjs",
                ".json",
                ".md",
                ".toml",
                ".lock",
                ".icns",
                ".gitignore",
            ]),
            excluded_file_names: owned(&[
                "package.json",
                "package.lock.json",
                "vite.config.js",
                "postcss.config.js",
                "build.rs",
                "app.css",
            ]),
        }
    }
}

impl ChangeFilter {
    pub fn keeps(&self, path: &str) -> bool {
        let lowercase = path.to_lowercase();
        let file_name = path.rsplit('/').next().unwrap_or(path);
        !self
            .excluded_extensions
            .iter()
            .any(|extension| lowercase.ends_with(&extension.to_lowercase()))
            && !self
                .excluded_file_names
                .iter()
                .any(|excluded| excluded == file_name)
    }
}

pub fn filter_changes(changes: &[FileChange], filter: &ChangeFilter) -> Vec<FileChange> {
    changes
        .iter()
        .filter(|change| filter.keeps(&change.path))
        .cloned()
        .collect()
}

/// Keeps only changes to `existing_paths`: files deleted since, or renamed
/// away from the path they had then, drop out of the history.
pub fn keep_existing<'a>(
    changes: &[FileChange],
    existing_paths: impl IntoIterator<Item = &'a str>,
) -> Vec<FileChange> {
    let existing: HashSet<&str> = existing_paths.into_iter().collect();
    changes
        .iter()
        .filter(|change| existing.contains(change.path.as_str()))
        .cloned()
        .collect()
}

/// Drops commits listing more than `maximum_files` files: mass reformatting,
/// renames and dependency bumps say nothing about which files belong together.
pub fn without_large_commits(changes: &[FileChange], maximum_files: usize) -> Vec<FileChange> {
    let mut sizes: HashMap<&str, usize> = HashMap::new();
    for change in changes {
        *sizes.entry(change.commit.as_str()).or_default() += 1;
    }
    changes
        .iter()
        .filter(|change| sizes[change.commit.as_str()] <= maximum_files)
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileFrequency {
    pub path: String,
    pub count: usize,
}

/// How many times each file changed, most changed first, ties broken by path.
pub fn change_frequency(changes: &[FileChange]) -> Vec<FileFrequency> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for change in changes {
        *counts.entry(change.path.as_str()).or_default() += 1;
    }
    let mut frequencies: Vec<FileFrequency> = counts
        .into_iter()
        .map(|(path, count)| FileFrequency {
            path: path.to_owned(),
            count,
        })
        .collect();
    frequencies.sort_by(|first, second| {
        second
            .count
            .cmp(&first.count)
            .then_with(|| first.path.cmp(&second.path))
    });
    frequencies
}

/// Heatmap data: which of the most changed files each commit touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangeMatrix {
    /// The most changed files, most changed first.
    pub files: Vec<String>,
    /// Commits touching at least one of `files`, in log order.
    pub commits: Vec<String>,
    /// `counts[commit][file]`: how many times that commit lists that file.
    pub counts: Vec<Vec<usize>>,
}

pub fn change_matrix(changes: &[FileChange], top_files: usize) -> ChangeMatrix {
    let files: Vec<String> = change_frequency(changes)
        .into_iter()
        .take(top_files)
        .map(|frequency| frequency.path)
        .collect();
    let file_columns: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(column, path)| (path.as_str(), column))
        .collect();

    let mut commits: Vec<String> = Vec::new();
    let mut commit_rows: HashMap<&str, usize> = HashMap::new();
    let mut counts: Vec<Vec<usize>> = Vec::new();
    for change in changes {
        let Some(&column) = file_columns.get(change.path.as_str()) else {
            continue;
        };
        let row = *commit_rows
            .entry(change.commit.as_str())
            .or_insert_with(|| {
                commits.push(change.commit.clone());
                counts.push(vec![0; files.len()]);
                counts.len() - 1
            });
        counts[row][column] += 1;
    }
    ChangeMatrix {
        files,
        commits,
        counts,
    }
}

/// Two files changed together in `weight` commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoChange {
    /// The alphabetically smaller path of the pair.
    pub first: String,
    pub second: String,
    pub weight: usize,
}

/// Pairs of files changed in the same commits, strongest first, then by path.
///
/// Counts are accumulated per commit in a map, so memory grows with the pairs
/// that actually occur rather than with the square of the file count.
pub fn co_occurrence(changes: &[FileChange]) -> Vec<CoChange> {
    let mut files_by_commit: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for change in changes {
        files_by_commit
            .entry(change.commit.as_str())
            .or_default()
            .insert(change.path.as_str());
    }
    let mut weights: HashMap<(&str, &str), usize> = HashMap::new();
    for files in files_by_commit.values() {
        let files: Vec<&str> = files.iter().copied().collect();
        for (position, &first) in files.iter().enumerate() {
            for &second in &files[position + 1..] {
                *weights.entry((first, second)).or_default() += 1;
            }
        }
    }
    let mut pairs: Vec<CoChange> = weights
        .into_iter()
        .map(|((first, second), weight)| CoChange {
            first: first.to_owned(),
            second: second.to_owned(),
            weight,
        })
        .collect();
    pairs.sort_by(|left, right| {
        right
            .weight
            .cmp(&left.weight)
            .then_with(|| left.first.cmp(&right.first))
            .then_with(|| left.second.cmp(&right.second))
    });
    pairs
}

/// The network of files changed together, laid out for drawing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CoChangeGraph {
    pub nodes: Vec<CoChangeNode>,
    pub edges: Vec<CoChangeEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CoChangeNode {
    pub path: String,
    /// Number of commits that touched this file; the original scaled node size by it.
    pub change_count: usize,
    pub position: Position,
}

/// An undirected edge between two indices of [`CoChangeGraph::nodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoChangeEdge {
    pub source: usize,
    pub target: usize,
    pub weight: usize,
}

/// Files that changed together with at least one other file, linked by co-change weight.
pub fn co_change_graph(changes: &[FileChange], seed: u64) -> CoChangeGraph {
    let mut interner = Interner::default();
    let edges: Vec<CoChangeEdge> = co_occurrence(changes)
        .into_iter()
        .map(|pair| CoChangeEdge {
            source: interner.index_of(&pair.first),
            target: interner.index_of(&pair.second),
            weight: pair.weight,
        })
        .collect();
    let names = interner.into_names();
    let pairs: Vec<(usize, usize)> = edges
        .iter()
        .map(|edge| (edge.source, edge.target))
        .collect();
    let positions = spring_layout(names.len(), &pairs, seed);
    let change_counts: HashMap<String, usize> = change_frequency(changes)
        .into_iter()
        .map(|frequency| (frequency.path, frequency.count))
        .collect();
    let nodes = names
        .into_iter()
        .zip(positions)
        .map(|(path, position)| CoChangeNode {
            change_count: change_counts.get(&path).copied().unwrap_or(0),
            path,
            position,
        })
        .collect();
    CoChangeGraph { nodes, edges }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222222222222222222222222222222222222";
    const THIRD: &str = "3333333333333333333333333333333333333333";

    fn change(commit: &str, path: &str) -> FileChange {
        FileChange {
            commit: commit.to_owned(),
            path: path.to_owned(),
        }
    }

    fn sample_log() -> String {
        format!(
            "commit {FIRST}\nsrc/a.rs\nsrc/b.rs\nREADME\n\ncommit {SECOND}\ncommitlint.config.js\nsrc/a.rs\n\ncommit {THIRD}\nsrc/a.rs\nsrc/b.rs\nlogo.PNG\n"
        )
    }

    #[test]
    fn headers_require_a_full_hash() {
        let changes = parse_git_log(&sample_log());
        assert_eq!(
            changes,
            [
                change(FIRST, "src/a.rs"),
                change(FIRST, "src/b.rs"),
                change(FIRST, "README"),
                change(SECOND, "commitlint.config.js"),
                change(SECOND, "src/a.rs"),
                change(THIRD, "src/a.rs"),
                change(THIRD, "src/b.rs"),
                change(THIRD, "logo.PNG"),
            ]
        );
    }

    #[test]
    fn sha256_hashes_and_stray_lines() {
        let sha256 = "a".repeat(64);
        let changes = parse_git_log(&format!(
            "orphan.txt\ncommit {sha256}\nx.py\ncommit deadbeef\n"
        ));
        assert_eq!(
            changes,
            [change(&sha256, "x.py"), change(&sha256, "commit deadbeef")]
        );
    }

    #[test]
    fn default_filter_matches_the_original_lists() {
        let filter = ChangeFilter::default();
        assert!(!filter.keeps("logo.PNG"));
        assert!(!filter.keeps("web/package.json"));
        assert!(!filter.keeps("crate/build.rs"));
        assert!(!filter.keeps(".gitignore"));
        assert!(filter.keeps("src/a.rs"));
        assert!(filter.keeps("README"));
        assert!(filter.keeps("commitlint.config.js"));
    }

    #[test]
    fn frequency_and_matrix() {
        let changes = parse_git_log(&sample_log());
        let frequency = change_frequency(&changes);
        assert_eq!(
            frequency[0],
            FileFrequency {
                path: "src/a.rs".to_owned(),
                count: 3
            }
        );
        assert_eq!(
            frequency[1],
            FileFrequency {
                path: "src/b.rs".to_owned(),
                count: 2
            }
        );

        let matrix = change_matrix(&changes, 2);
        assert_eq!(matrix.files, ["src/a.rs", "src/b.rs"]);
        assert_eq!(matrix.commits, [FIRST, SECOND, THIRD]);
        assert_eq!(matrix.counts, [vec![1, 1], vec![1, 0], vec![1, 1]]);
    }

    #[test]
    fn co_occurrence_counts_shared_commits() {
        let changes = filter_changes(&parse_git_log(&sample_log()), &ChangeFilter::default());
        let pairs = co_occurrence(&changes);
        assert_eq!(
            pairs[0],
            CoChange {
                first: "src/a.rs".to_owned(),
                second: "src/b.rs".to_owned(),
                weight: 2
            }
        );
        assert_eq!(pairs.len(), 4);
        assert!(pairs.iter().all(|pair| pair.first < pair.second));
    }

    #[test]
    fn co_change_graph_links_files_with_their_counts() {
        let changes = filter_changes(&parse_git_log(&sample_log()), &ChangeFilter::default());
        let graph = co_change_graph(&changes, 3);
        assert_eq!(graph.nodes[0].path, "src/a.rs");
        assert_eq!(graph.nodes[0].change_count, 3);
        assert_eq!(
            graph.edges[0],
            CoChangeEdge {
                source: 0,
                target: 1,
                weight: 2
            }
        );
        assert_eq!(graph, co_change_graph(&changes, 3));
    }
}
