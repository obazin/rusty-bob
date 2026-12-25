//! Weak typing weighted by how much of the codebase consumes it.
//!
//! An untyped or dynamically typed public function leaves every caller
//! without the checker's help, so its cost grows with the number of files
//! calling it: a weakly typed leaf is a local matter, a weakly typed
//! foundation spreads uncertainty through the codebase.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::analysis::{FileAnalysis, TypingMetrics, Weakness};
use crate::dependency::DependencyKind;
use crate::resolution::Resolution;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypingReport {
    /// Files with type annotations: all but JavaScript and Svelte
    /// components whose scripts are JavaScript.
    pub file_count: usize,
    pub slot_count: usize,
    pub weak_slot_count: usize,
    pub public_slot_count: usize,
    pub public_weak_slot_count: usize,
    /// `weak_slot_count / slot_count`; `None` without slots. Untyped tests
    /// and scripts weigh as much as the code everything relies on.
    pub weak_share: Option<f64>,
    /// The share of public slots that are weak, each slot counted once per
    /// file depending on it: how much of what files actually use from each
    /// other is weakly typed. Code nothing depends on does not count. `None`
    /// when no file with public slots has dependents.
    pub consumed_weak_share: Option<f64>,
    pub escape_hatch_count: usize,
    /// Files whose public functions have weak slots and that other files
    /// depend on, highest penalty first.
    pub files_by_penalty: Vec<FileTyping>,
}

/// The weak typing of one file and how far it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileTyping {
    pub path: String,
    pub public_slot_count: usize,
    /// Public slots without a type.
    pub public_missing: usize,
    /// Public slots with `Any`, `any`, `Object` or `dyn Any`.
    pub public_dynamic: usize,
    /// Weak slots of private functions, which only this file sees.
    pub private_weak: usize,
    pub escape_hatch_count: usize,
    /// Distinct files using this one directly. `mod` declarations and
    /// re-export statements do not count: they pass names on without using them.
    pub dependents: usize,
    /// Distinct files using this one directly or through other files.
    pub transitive_dependents: usize,
    /// `(public_missing + public_dynamic) × dependents`.
    pub penalty: usize,
}

pub fn typing_report(resolution: &Resolution, analyses: &[FileAnalysis]) -> TypingReport {
    let users = users_by_file(resolution);
    let typed: Vec<&TypingMetrics> = analyses
        .iter()
        .filter_map(|analysis| analysis.typing.as_ref())
        .collect();
    let slot_count = typed.iter().map(|typing| typing.slot_count).sum();
    let weak_slot_count = typed.iter().map(|typing| typing.weak_slots.len()).sum();
    let consumed_slots: usize = analyses
        .iter()
        .filter_map(|analysis| {
            let dependents = users.get(analysis.path.as_str()).map_or(0, HashSet::len);
            Some(analysis.typing.as_ref()?.public_slot_count * dependents)
        })
        .sum();
    let files = file_typings(resolution, analyses);
    let consumed_weak_slots: usize = files.iter().map(|file| file.penalty).sum();

    TypingReport {
        file_count: typed.len(),
        slot_count,
        weak_slot_count,
        public_slot_count: typed.iter().map(|typing| typing.public_slot_count).sum(),
        public_weak_slot_count: typed
            .iter()
            .map(|typing| typing.weak_slots.iter().filter(|slot| slot.public).count())
            .sum(),
        weak_share: (slot_count > 0).then_some(weak_slot_count as f64 / slot_count as f64),
        consumed_weak_share: (consumed_slots > 0)
            .then_some(consumed_weak_slots as f64 / consumed_slots as f64),
        escape_hatch_count: typed.iter().map(|typing| typing.escape_hatches.len()).sum(),
        files_by_penalty: files,
    }
}

/// Files with a penalty, highest first.
pub(crate) fn file_typings(resolution: &Resolution, analyses: &[FileAnalysis]) -> Vec<FileTyping> {
    let users = users_by_file(resolution);
    let mut files: Vec<FileTyping> = analyses
        .iter()
        .filter_map(|analysis| {
            let typing = analysis.typing.as_ref()?;
            let public_weakness = |weakness: Weakness| {
                typing
                    .weak_slots
                    .iter()
                    .filter(|slot| slot.public && slot.weakness == weakness)
                    .count()
            };
            let public_missing = public_weakness(Weakness::Missing);
            let public_dynamic = public_weakness(Weakness::Dynamic);
            let dependents = users.get(analysis.path.as_str()).map_or(0, HashSet::len);
            let penalty = (public_missing + public_dynamic) * dependents;
            (penalty > 0).then(|| FileTyping {
                path: analysis.path.clone(),
                public_slot_count: typing.public_slot_count,
                public_missing,
                public_dynamic,
                private_weak: typing.weak_slots.len() - public_missing - public_dynamic,
                escape_hatch_count: typing.escape_hatches.len(),
                dependents,
                transitive_dependents: transitive_users(&analysis.path, &users),
                penalty,
            })
        })
        .collect();
    files.sort_by(|first, second| {
        second
            .penalty
            .cmp(&first.penalty)
            .then_with(|| second.dependents.cmp(&first.dependents))
            .then_with(|| first.path.cmp(&second.path))
    });
    files
}

/// The distinct files using each file. `mod` declarations and re-export
/// statements pass names on without using them, so they do not count.
fn users_by_file(resolution: &Resolution) -> HashMap<&str, HashSet<&str>> {
    let mut users: HashMap<&str, HashSet<&str>> = HashMap::new();
    for dependency in &resolution.dependencies {
        if !matches!(
            dependency.kind,
            DependencyKind::ModuleDeclaration | DependencyKind::ReExport
        ) {
            users
                .entry(dependency.target.as_str())
                .or_default()
                .insert(dependency.source.as_str());
        }
    }
    users
}

/// Files reaching `path` through one or more dependencies, `path` itself excluded.
fn transitive_users(path: &str, users: &HashMap<&str, HashSet<&str>>) -> usize {
    let mut reached: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = vec![path];
    while let Some(file) = pending.pop() {
        for user in users.get(file).into_iter().flatten() {
            if *user != path && reached.insert(user) {
                pending.push(user);
            }
        }
    }
    reached.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::dependency::Dependency;
    use crate::language::analyze_file;

    #[test]
    fn penalty_grows_with_dependents_and_ignores_leaves() {
        let analyses = vec![
            // Two public weak slots (parameter, return), one private.
            analyze_file(
                Language::Python,
                b"def shared(x): ...\ndef _helper(y: int): ...\n",
                "core.py",
            ),
            // Fully typed.
            analyze_file(
                Language::Python,
                b"def typed(x: int) -> int: ...\n",
                "typed.py",
            ),
            // Weak, but nothing uses it.
            analyze_file(Language::Python, b"def main(argv): ...\n", "main.py"),
            analyze_file(Language::Python, b"x = 1\n", "a.py"),
            analyze_file(Language::JavaScript, b"function f(a) {}\n", "b.js"),
        ];
        let resolution = Resolution {
            dependencies: vec![
                Dependency::new("a.py", "core.py", DependencyKind::FromImport),
                Dependency::new("a.py", "core.py", DependencyKind::Import),
                Dependency::new("typed.py", "core.py", DependencyKind::Import),
                Dependency::new("main.py", "a.py", DependencyKind::Import),
                Dependency::new("main.py", "typed.py", DependencyKind::Import),
                // Re-exports pass names on: not a use.
                Dependency::new("b.js", "core.py", DependencyKind::ReExport),
            ],
            ..Resolution::default()
        };
        let report = typing_report(&resolution, &analyses);
        assert_eq!(report.file_count, 4);
        // core 4 + 2, typed 2, main 2, a 0.
        assert_eq!((report.slot_count, report.weak_slot_count), (8, 5));
        assert_eq!(report.public_weak_slot_count, 4);
        // core: 2 weak of 2 public slots, 2 dependents; typed: 0 of 2, 1 dependent; main is unused.
        assert_eq!(report.weak_share, Some(5.0 / 8.0));
        assert_eq!(report.consumed_weak_share, Some(4.0 / 6.0));
        assert_eq!(
            report.files_by_penalty,
            [FileTyping {
                path: "core.py".to_owned(),
                public_slot_count: 2,
                public_missing: 2,
                public_dynamic: 0,
                private_weak: 1,
                escape_hatch_count: 0,
                dependents: 2,
                transitive_dependents: 3,
                penalty: 4,
            }]
        );
    }
}
