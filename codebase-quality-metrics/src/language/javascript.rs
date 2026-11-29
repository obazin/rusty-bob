//! JavaScript analysis, also used for TypeScript (the node kinds involved are shared).

use tree_sitter::Node;

use super::{Visit, node_text, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath};
use crate::dependency::DependencyKind;

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    visit_descendants(root, |node| match node.kind() {
        "import_statement" => {
            if let Some(source) = import_source(node) {
                analysis
                    .imports
                    .push(module_import(source, source_code, DependencyKind::Import));
            }
            Visit::Skip
        }
        "call_expression" => {
            if let Some(argument) = required_module(node, source_code) {
                analysis.imports.push(module_import(
                    argument,
                    source_code,
                    DependencyKind::Require,
                ));
            }
            // Calls nest: `wrap(require('a'))`, `describe(() => require('b'))`.
            Visit::Descend
        }
        _ => Visit::Descend,
    });
}

fn module_import(string: Node, source_code: &[u8], kind: DependencyKind) -> Import {
    let specifier = unquote(&node_text(string, source_code)).to_owned();
    Import {
        paths: vec![specifier_path(&specifier)],
        text: specifier,
        kind,
    }
}

fn unquote(text: &str) -> &str {
    let quotes: &[char] = &['\'', '"', '`'];
    text.strip_prefix(quotes)
        .and_then(|inner| inner.strip_suffix(quotes))
        .unwrap_or(text)
}

/// `'./a/b'` → level 1, `["a", "b"]`; `'../a'` → level 2, `["a"]`; `'pkg/sub'` → level 0.
/// Bundler query and fragment suffixes (`'./data.txt?raw'`) are not part of the path.
fn specifier_path(specifier: &str) -> ImportPath {
    let path = specifier.split(['?', '#']).next().unwrap_or(specifier);
    let mut parts = path.split('/').peekable();
    let mut relative_level = 0;
    while let Some(&part) = parts.peek() {
        match part {
            "." => relative_level = relative_level.max(1),
            ".." => relative_level = relative_level.max(1) + 1,
            _ => break,
        }
        parts.next();
    }
    ImportPath {
        relative_level,
        ..ImportPath::absolute(
            parts
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// The module string of `import … from 'a'`, or of TypeScript's `import x = require('a')`.
fn import_source(statement: Node) -> Option<Node> {
    if let Some(source) = statement.child_by_field_name("source") {
        return Some(source);
    }
    let mut cursor = statement.walk();
    let require_clause = statement
        .named_children(&mut cursor)
        .find(|child| child.kind() == "import_require_clause");
    require_clause.and_then(|clause| clause.child_by_field_name("source"))
}

/// The string literal passed to `require(…)`, if `call` is such a call.
///
/// `require()` and `require(variable)` name no static module and yield nothing.
fn required_module<'tree>(call: Node<'tree>, source_code: &[u8]) -> Option<Node<'tree>> {
    let function = call.child_by_field_name("function")?;
    if function.kind() != "identifier" || node_text(function, source_code) != "require" {
        return None;
    }
    let arguments = call.child_by_field_name("arguments")?;
    if arguments.kind() != "arguments" {
        return None;
    }
    let mut cursor = arguments.walk();
    let first_argument = arguments
        .named_children(&mut cursor)
        .find(|argument| argument.kind() != "comment")?;
    (first_argument.kind() == "string").then_some(first_argument)
}

#[cfg(test)]
mod tests {
    use super::specifier_path;
    use crate::analysis::ImportPath;
    use crate::dependency::DependencyKind;
    use crate::language::{Language, analyze_file};

    fn imports(language: Language, source_code: &str) -> Vec<(String, DependencyKind)> {
        analyze_file(language, source_code.as_bytes(), "src/a.js")
            .imports
            .into_iter()
            .map(|import| (import.text, import.kind))
            .collect()
    }

    fn owned(text: &str, kind: DependencyKind) -> (String, DependencyKind) {
        (text.to_owned(), kind)
    }

    #[test]
    fn imports_and_top_level_requires() {
        assert_eq!(
            imports(
                Language::JavaScript,
                "const y = require('y');\nimport z from './z';"
            ),
            [
                owned("y", DependencyKind::Require),
                owned("./z", DependencyKind::Import)
            ]
        );
    }

    #[test]
    fn requires_nested_inside_other_calls_are_found() {
        let source_code =
            "foo(require('x'));\ndescribe('suite', () => { const b = require(\"b\"); });";
        assert_eq!(
            imports(Language::JavaScript, source_code),
            [
                owned("x", DependencyKind::Require),
                owned("b", DependencyKind::Require)
            ]
        );
    }

    #[test]
    fn requires_without_a_string_argument_are_ignored() {
        assert!(
            imports(
                Language::JavaScript,
                "require();\nrequire(name);\nrequire(/* c */);"
            )
            .is_empty()
        );
    }

    #[test]
    fn typescript_shares_the_javascript_rules() {
        let source_code =
            "import type { A } from './a';\nimport b = require('./b');\nlet c: C = require('c');";
        assert_eq!(
            imports(Language::TypeScript, source_code),
            [
                owned("./a", DependencyKind::Import),
                owned("./b", DependencyKind::Import),
                owned("c", DependencyKind::Require)
            ]
        );
    }

    #[test]
    fn specifiers_become_relative_paths() {
        let path = |level: usize, segments: &[&str]| ImportPath {
            relative_level: level,
            ..ImportPath::absolute(
                segments
                    .iter()
                    .map(|segment| (*segment).to_owned())
                    .collect(),
            )
        };
        assert_eq!(specifier_path("./a/b"), path(1, &["a", "b"]));
        assert_eq!(specifier_path("../../a"), path(3, &["a"]));
        assert_eq!(specifier_path("."), path(1, &[]));
        assert_eq!(
            specifier_path("@scope/pkg/sub"),
            path(0, &["@scope", "pkg", "sub"])
        );
        assert_eq!(
            specifier_path("../data/game.pgn?raw"),
            path(2, &["data", "game.pgn"])
        );
        assert_eq!(specifier_path("./icon.svg#symbol"), path(1, &["icon.svg"]));
    }
}
