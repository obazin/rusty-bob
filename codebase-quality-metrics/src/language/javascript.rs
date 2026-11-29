//! JavaScript extraction, also used for TypeScript (the node kinds involved are shared).

use tree_sitter::Node;

use super::{Visit, node_text, visit_descendants};
use crate::dependency::{Dependency, DependencyKind};

pub(super) fn extract(
    root: Node,
    source_code: &[u8],
    file_path: &str,
    dependencies: &mut Vec<Dependency>,
) {
    visit_descendants(root, |node| match node.kind() {
        "import_statement" => {
            if let Some(source) = import_source(node) {
                dependencies.push(Dependency::new(
                    file_path,
                    node_text(source, source_code),
                    DependencyKind::Import,
                ));
            }
            Visit::Skip
        }
        "call_expression" => {
            if let Some(argument) = required_module(node, source_code) {
                dependencies.push(Dependency::new(
                    file_path,
                    node_text(argument, source_code),
                    DependencyKind::Require,
                ));
            }
            // Calls nest: `wrap(require('a'))`, `describe(() => require('b'))`.
            Visit::Descend
        }
        _ => Visit::Descend,
    });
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
    use crate::dependency::DependencyKind;
    use crate::language::{Language, extract_dependencies};

    fn extract(language: Language, source_code: &str) -> Vec<(String, DependencyKind)> {
        extract_dependencies(language, source_code.as_bytes(), "src/a.js")
            .into_iter()
            .map(|dependency| (dependency.target, dependency.kind))
            .collect()
    }

    #[test]
    fn imports_and_top_level_requires() {
        assert_eq!(
            extract(
                Language::JavaScript,
                "const y = require('y');\nimport z from './z';"
            ),
            [
                ("'y'".to_owned(), DependencyKind::Require),
                ("'./z'".to_owned(), DependencyKind::Import)
            ]
        );
    }

    #[test]
    fn requires_nested_inside_other_calls_are_found() {
        let source_code =
            "foo(require('x'));\ndescribe('suite', () => { const b = require(\"b\"); });";
        assert_eq!(
            extract(Language::JavaScript, source_code),
            [
                ("'x'".to_owned(), DependencyKind::Require),
                ("\"b\"".to_owned(), DependencyKind::Require)
            ]
        );
    }

    #[test]
    fn requires_without_a_string_argument_are_ignored() {
        assert!(
            extract(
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
            extract(Language::TypeScript, source_code),
            [
                ("'./a'".to_owned(), DependencyKind::Import),
                ("'./b'".to_owned(), DependencyKind::Import),
                ("'c'".to_owned(), DependencyKind::Require)
            ]
        );
    }
}
