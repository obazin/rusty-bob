//! Blocks of markup repeated across the codebase: candidates for a component.
//!
//! Subtrees of the same structure (tags, attribute names and nesting) form a
//! group. A group whose every member sits directly inside a member of one
//! larger group is part of that larger copy and is not reported on its own.

use std::collections::HashMap;

use serde::Serialize;

use crate::analysis::{FileAnalysis, Fingerprint};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DuplicationReport {
    /// Groups found, before any truncation.
    pub group_count: usize,
    /// Elements that factoring every group into a component would remove:
    /// the size of each group's block times its occurrences beyond the first.
    pub duplicated_element_count: usize,
    /// Largest saving first (`element_count × (occurrences − 1)`), identical
    /// copies first among equals.
    pub groups: Vec<DuplicateGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DuplicateGroup {
    /// Elements in one copy.
    pub element_count: usize,
    /// Lines of the first copy.
    pub line_count: usize,
    /// Whether every copy has the same text, whitespace aside; otherwise
    /// they share their structure but differ in texts, attribute values or
    /// expressions.
    pub identical: bool,
    /// In file order.
    pub occurrences: Vec<Occurrence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Occurrence {
    pub file: String,
    pub line: usize,
    pub end_line: usize,
}

pub fn duplication_report(analyses: &[FileAnalysis]) -> DuplicationReport {
    // Every fingerprint, as (file, fingerprint), grouped by structure.
    let mut by_structure: HashMap<u64, Vec<(&FileAnalysis, &Fingerprint)>> = HashMap::new();
    for analysis in analyses {
        for fingerprint in &analysis.fingerprints {
            by_structure
                .entry(fingerprint.structure)
                .or_default()
                .push((analysis, fingerprint));
        }
    }
    by_structure.retain(|_, members| members.len() >= 2);

    let mut groups: Vec<DuplicateGroup> = by_structure
        .values()
        .filter(|members| !part_of_larger_copy(members, &by_structure))
        .map(|members| {
            let mut occurrences: Vec<Occurrence> = members
                .iter()
                .map(|(analysis, fingerprint)| Occurrence {
                    file: analysis.path.clone(),
                    line: fingerprint.line,
                    end_line: fingerprint.end_line,
                })
                .collect();
            occurrences
                .sort_by(|left, right| (&left.file, left.line).cmp(&(&right.file, right.line)));
            let first = &occurrences[0];
            DuplicateGroup {
                element_count: members[0].1.element_count,
                line_count: first.end_line - first.line + 1,
                identical: members
                    .iter()
                    .all(|(_, fingerprint)| fingerprint.exact == members[0].1.exact),
                occurrences,
            }
        })
        .collect();
    groups.sort_by(|left, right| {
        saving(right)
            .cmp(&saving(left))
            .then(right.identical.cmp(&left.identical))
            .then_with(|| {
                let (left, right) = (&left.occurrences[0], &right.occurrences[0]);
                (&left.file, left.line).cmp(&(&right.file, right.line))
            })
    });
    DuplicationReport {
        group_count: groups.len(),
        duplicated_element_count: groups.iter().map(saving).sum(),
        groups,
    }
}

fn saving(group: &DuplicateGroup) -> usize {
    group.element_count * (group.occurrences.len() - 1)
}

/// Whether every member's enclosing subtree belongs to one same group: the
/// members are then copied along with a larger block.
fn part_of_larger_copy(
    members: &[(&FileAnalysis, &Fingerprint)],
    groups: &HashMap<u64, Vec<(&FileAnalysis, &Fingerprint)>>,
) -> bool {
    let mut parents = members.iter().map(|(analysis, fingerprint)| {
        fingerprint
            .parent
            .map(|parent| analysis.fingerprints[parent].structure)
    });
    let Some(Some(first)) = parents.next() else {
        return false;
    };
    groups.contains_key(&first) && parents.all(|parent| parent == Some(first))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;

    /// A file holding the given fingerprints, as
    /// `(structure, exact, line, element_count, parent)`.
    fn file(path: &str, fingerprints: &[(u64, u64, usize, usize, Option<usize>)]) -> FileAnalysis {
        let mut analysis = analyze_file(Language::Svelte, b"", path);
        analysis.fingerprints = fingerprints
            .iter()
            .map(
                |&(structure, exact, line, element_count, parent)| Fingerprint {
                    structure,
                    exact,
                    line,
                    end_line: line + 4,
                    element_count,
                    parent,
                },
            )
            .collect();
        analysis
    }

    /// `(element_count, identical, [(file, line)])` of a group.
    type GroupSummary = (usize, bool, Vec<(String, usize)>);

    fn groups(analyses: &[FileAnalysis]) -> Vec<GroupSummary> {
        duplication_report(analyses)
            .groups
            .into_iter()
            .map(|group| {
                (
                    group.element_count,
                    group.identical,
                    group
                        .occurrences
                        .into_iter()
                        .map(|occurrence| (occurrence.file, occurrence.line))
                        .collect(),
                )
            })
            .collect()
    }

    fn at(file: &str, line: usize) -> (String, usize) {
        (file.to_owned(), line)
    }

    #[test]
    fn subtrees_of_one_structure_form_a_group() {
        let analyses = [
            file("b.svelte", &[(1, 10, 30, 5, None), (2, 20, 50, 4, None)]),
            file("a.svelte", &[(1, 11, 10, 5, None)]),
        ];
        assert_eq!(
            groups(&analyses),
            [(5, false, vec![at("a.svelte", 10), at("b.svelte", 30)])]
        );
        let report = duplication_report(&analyses);
        assert_eq!(
            (report.group_count, report.duplicated_element_count),
            (1, 5)
        );
        assert_eq!(report.groups[0].line_count, 5);
    }

    #[test]
    fn copies_inside_a_larger_copy_are_not_reported_on_their_own() {
        // Parent 1 holds child 2, which holds grandchild 3, in both files.
        let copy = [
            (1, 1, 1, 9, None),
            (2, 2, 2, 6, Some(0)),
            (3, 3, 3, 4, Some(1)),
        ];
        let analyses = [file("a.svelte", &copy), file("b.svelte", &copy)];
        assert_eq!(
            groups(&analyses),
            [(9, true, vec![at("a.svelte", 1), at("b.svelte", 1)])]
        );
    }

    #[test]
    fn copies_also_found_elsewhere_are_reported() {
        let copy = [(1, 1, 1, 9, None), (2, 2, 2, 6, Some(0))];
        let analyses = [
            file("a.svelte", &copy),
            file("b.svelte", &copy),
            file("c.svelte", &[(2, 2, 7, 6, None)]),
        ];
        assert_eq!(
            groups(&analyses),
            [
                (
                    6,
                    true,
                    vec![at("a.svelte", 2), at("b.svelte", 2), at("c.svelte", 7)]
                ),
                (9, true, vec![at("a.svelte", 1), at("b.svelte", 1)]),
            ]
        );
    }

    #[test]
    fn copies_side_by_side_in_one_element_are_reported() {
        let analyses = [file(
            "a.svelte",
            &[
                (1, 1, 1, 9, None),
                (2, 2, 2, 4, Some(0)),
                (2, 2, 6, 4, Some(0)),
            ],
        )];
        assert_eq!(
            groups(&analyses),
            [(4, true, vec![at("a.svelte", 2), at("a.svelte", 6)])]
        );
    }

    #[test]
    fn the_largest_saving_comes_first_then_identical_copies() {
        let analyses = [
            file(
                "a.svelte",
                &[(1, 1, 1, 4, None), (2, 2, 10, 6, None), (3, 3, 20, 6, None)],
            ),
            file(
                "b.svelte",
                &[(1, 1, 1, 4, None), (2, 9, 10, 6, None), (3, 3, 20, 6, None)],
            ),
            file("c.svelte", &[(1, 1, 1, 4, None)]),
        ];
        // Savings: 4 × 2 = 8, then 6 × 1 = 6 twice, the identical one first.
        assert_eq!(
            groups(&analyses),
            [
                (
                    4,
                    true,
                    vec![at("a.svelte", 1), at("b.svelte", 1), at("c.svelte", 1)]
                ),
                (6, true, vec![at("a.svelte", 20), at("b.svelte", 20)]),
                (6, false, vec![at("a.svelte", 10), at("b.svelte", 10)]),
            ]
        );
        assert_eq!(duplication_report(&analyses).duplicated_element_count, 20);
    }

    #[test]
    fn repeated_markup_is_found_across_components() {
        let dialog = |path: &str, body: &str| {
            let source_code = format!(
                "<Modal open>\n  <p class=\"body\">{body}</p>\n  <div class=\"actions\">\n    <GhostButton text=\"Cancel\" />\n    <PrimaryButton text=\"Delete\" />\n  </div>\n</Modal>"
            );
            analyze_file(Language::Svelte, source_code.as_bytes(), path)
        };
        let analyses = [
            dialog("src/DeleteGames.svelte", "Delete these games?"),
            dialog("src/DeleteCorpus.svelte", "Delete this corpus?"),
        ];
        assert_eq!(
            groups(&analyses),
            [(
                5,
                false,
                vec![
                    at("src/DeleteCorpus.svelte", 1),
                    at("src/DeleteGames.svelte", 1)
                ]
            )]
        );
    }

    #[test]
    fn no_markup_gives_no_groups() {
        let report = duplication_report(&[file("a.svelte", &[(1, 1, 1, 4, None)])]);
        assert_eq!(
            (report.group_count, report.duplicated_element_count),
            (0, 0)
        );
        assert!(report.groups.is_empty());
    }
}
