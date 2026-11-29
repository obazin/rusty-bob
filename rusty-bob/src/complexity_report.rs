//! Function and file complexity rankings, from the functions measured in each file.

use serde::Serialize;

use crate::analysis::FileAnalysis;
use crate::statistics::Statistics;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComplexityReport {
    pub function_count: usize,
    /// Over all functions; `None` when there are none.
    pub cyclomatic_complexity: Option<Statistics>,
    /// Over all functions; `None` when there are none.
    pub cognitive_complexity: Option<Statistics>,
    /// Most cyclomatically complex first.
    pub functions_by_cyclomatic_complexity: Vec<FunctionComplexity>,
    /// Most cognitively complex first.
    pub functions_by_cognitive_complexity: Vec<FunctionComplexity>,
    /// Highest total cyclomatic complexity first.
    pub files_by_complexity: Vec<FileComplexity>,
}

/// A function and where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionComplexity {
    pub path: String,
    pub name: String,
    pub line: usize,
    pub length: usize,
    pub cyclomatic_complexity: usize,
    pub cognitive_complexity: usize,
}

/// The functions of one file, added up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileComplexity {
    pub path: String,
    pub function_count: usize,
    /// Sum over the file's functions.
    pub cyclomatic_complexity: usize,
    /// Sum over the file's functions.
    pub cognitive_complexity: usize,
    /// Of the file's most cyclomatically complex function.
    pub maximum_cyclomatic_complexity: usize,
    /// That function's name (the first one, if several tie).
    pub most_complex_function: String,
}

pub fn complexity_report(analyses: &[FileAnalysis]) -> ComplexityReport {
    let functions: Vec<FunctionComplexity> = analyses
        .iter()
        .flat_map(|analysis| {
            analysis
                .functions
                .iter()
                .map(|function| FunctionComplexity {
                    path: analysis.path.clone(),
                    name: function.name.clone(),
                    line: function.line,
                    length: function.length,
                    cyclomatic_complexity: function.cyclomatic_complexity,
                    cognitive_complexity: function.cognitive_complexity,
                })
        })
        .collect();

    let ranked = |primary: fn(&FunctionComplexity) -> usize,
                  secondary: fn(&FunctionComplexity) -> usize| {
        let mut ranked = functions.clone();
        ranked.sort_by(|first, second| {
            primary(second)
                .cmp(&primary(first))
                .then_with(|| secondary(second).cmp(&secondary(first)))
                .then_with(|| (&first.path, first.line).cmp(&(&second.path, second.line)))
        });
        ranked
    };
    let cyclomatic = |function: &FunctionComplexity| function.cyclomatic_complexity;
    let cognitive = |function: &FunctionComplexity| function.cognitive_complexity;

    ComplexityReport {
        function_count: functions.len(),
        cyclomatic_complexity: Statistics::from_values(functions.iter().map(cyclomatic)),
        cognitive_complexity: Statistics::from_values(functions.iter().map(cognitive)),
        functions_by_cyclomatic_complexity: ranked(cyclomatic, cognitive),
        functions_by_cognitive_complexity: ranked(cognitive, cyclomatic),
        files_by_complexity: file_complexities(analyses),
    }
}

/// Files with at least one function, highest total cyclomatic complexity first.
pub(crate) fn file_complexities(analyses: &[FileAnalysis]) -> Vec<FileComplexity> {
    let mut files: Vec<FileComplexity> = analyses
        .iter()
        .filter(|analysis| !analysis.functions.is_empty())
        .map(|analysis| {
            let most_complex = analysis
                .functions
                .iter()
                .rev()
                .max_by_key(|function| function.cyclomatic_complexity);
            FileComplexity {
                path: analysis.path.clone(),
                function_count: analysis.functions.len(),
                cyclomatic_complexity: analysis
                    .functions
                    .iter()
                    .map(|function| function.cyclomatic_complexity)
                    .sum(),
                cognitive_complexity: analysis
                    .functions
                    .iter()
                    .map(|function| function.cognitive_complexity)
                    .sum(),
                maximum_cyclomatic_complexity: most_complex
                    .map_or(0, |function| function.cyclomatic_complexity),
                most_complex_function: most_complex
                    .map(|function| function.name.clone())
                    .unwrap_or_default(),
            }
        })
        .collect();
    files.sort_by(|first, second| {
        second
            .cyclomatic_complexity
            .cmp(&first.cyclomatic_complexity)
            .then_with(|| second.cognitive_complexity.cmp(&first.cognitive_complexity))
            .then_with(|| first.path.cmp(&second.path))
    });
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;

    fn analyses() -> Vec<FileAnalysis> {
        vec![
            analyze_file(
                Language::Rust,
                b"fn flat(a: u8) -> u8 { match a { 0 => 1, 1 => 2, 2 => 3, _ => 4 } }\nfn tiny() {}\n",
                "src/a.rs",
            ),
            analyze_file(
                Language::Rust,
                b"fn nested(a: bool, b: bool) { if a { if b { if a && b {} } } }\n",
                "src/b.rs",
            ),
            analyze_file(Language::Rust, b"struct Empty;\n", "src/c.rs"),
        ]
    }

    #[test]
    fn functions_are_ranked_by_each_metric() {
        let report = complexity_report(&analyses());
        assert_eq!(report.function_count, 3);
        let by_cyclomatic: Vec<(&str, usize, usize)> = report
            .functions_by_cyclomatic_complexity
            .iter()
            .map(|function| {
                (
                    function.name.as_str(),
                    function.cyclomatic_complexity,
                    function.cognitive_complexity,
                )
            })
            .collect();
        // A flat `match` is simple to read but has many paths; nested `if`s the reverse.
        assert_eq!(
            by_cyclomatic,
            [("nested", 5, 7), ("flat", 4, 1), ("tiny", 1, 0)]
        );
        let by_cognitive: Vec<&str> = report
            .functions_by_cognitive_complexity
            .iter()
            .map(|function| function.name.as_str())
            .collect();
        assert_eq!(by_cognitive, ["nested", "flat", "tiny"]);
        assert_eq!(
            report
                .cyclomatic_complexity
                .map(|statistics| statistics.maximum),
            Some(5)
        );
    }

    #[test]
    fn files_add_up_their_functions() {
        let files = file_complexities(&analyses());
        let summary: Vec<(&str, usize, usize, usize, usize)> = files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.function_count,
                    file.cyclomatic_complexity,
                    file.cognitive_complexity,
                    file.maximum_cyclomatic_complexity,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [("src/b.rs", 1, 5, 7, 5), ("src/a.rs", 2, 5, 1, 4)]
        );
        let most_complex: Vec<&str> = files
            .iter()
            .map(|file| file.most_complex_function.as_str())
            .collect();
        assert_eq!(most_complex, ["nested", "flat"]);
    }

    #[test]
    fn no_functions_no_statistics() {
        let report = complexity_report(&[]);
        assert_eq!(report.function_count, 0);
        assert_eq!(report.cyclomatic_complexity, None);
        assert!(report.files_by_complexity.is_empty());
    }
}
