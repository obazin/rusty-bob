use tree_sitter::Node;

use super::complexity::{Construct, Rules, field_text, logical_operator};
use super::{Visit, node_text, split_path, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath};
use crate::dependency::DependencyKind;

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        declared_names(statement, source_code, &mut analysis.declarations);
    }
    visit_descendants(root, |node| match node.kind() {
        "import_statement" => {
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let path = imported_name(name, source_code);
                // Aliased imports keep their full text (`numpy as np`), as before.
                analysis.imports.push(Import {
                    text: node_text(name, source_code),
                    kind: DependencyKind::Import,
                    paths: vec![path],
                });
            }
            Visit::Skip
        }
        "import_from_statement" => {
            if let Some(import) = from_import(node, source_code) {
                analysis.imports.push(import);
            }
            Visit::Skip
        }
        _ => Visit::Descend,
    });
}

/// Names a top-level statement defines: `class A`, `def f`, decorated
/// definitions, and plain assignments (`X = 1`, `a, b = …`, `Y: int = 2`).
fn declared_names(statement: Node, source_code: &[u8], declarations: &mut Vec<String>) {
    match statement.kind() {
        "class_definition" | "function_definition" => {
            if let Some(name) = statement.child_by_field_name("name") {
                declarations.push(node_text(name, source_code));
            }
        }
        "decorated_definition" => {
            if let Some(definition) = statement.child_by_field_name("definition") {
                declared_names(definition, source_code, declarations);
            }
        }
        "expression_statement" => {
            let mut cursor = statement.walk();
            for assignment in statement
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "assignment")
            {
                let Some(left) = assignment.child_by_field_name("left") else {
                    continue;
                };
                if left.kind() == "identifier" {
                    declarations.push(node_text(left, source_code));
                } else {
                    let mut cursor = left.walk();
                    declarations.extend(
                        left.named_children(&mut cursor)
                            .filter(|target| target.kind() == "identifier")
                            .map(|target| node_text(target, source_code)),
                    );
                }
            }
        }
        _ => {}
    }
}

/// A `dotted_name` or `aliased_import` as an absolute path whose every
/// segment must be a module, as `import a.b` requires.
fn imported_name(name: Node, source_code: &[u8]) -> ImportPath {
    let (dotted, alias) = if name.kind() == "aliased_import" {
        (
            name.child_by_field_name("name"),
            name.child_by_field_name("alias")
                .map(|alias| node_text(alias, source_code)),
        )
    } else {
        (Some(name), None)
    };
    let segments = dotted
        .map(|dotted| split_path(&node_text(dotted, source_code), "."))
        .unwrap_or_default();
    ImportPath {
        alias,
        minimum_segments: segments.len(),
        ..ImportPath::absolute(segments)
    }
}

/// `from module import a, b as c` gives one path per imported name, each the
/// module followed by the name, so a name that is itself a submodule
/// (`from package import submodule`) can resolve to its own file.
fn from_import(statement: Node, source_code: &[u8]) -> Option<Import> {
    let module_name = statement.child_by_field_name("module_name")?;
    let (relative_level, module) = if module_name.kind() == "relative_import" {
        let mut cursor = module_name.walk();
        let mut level = 0;
        let mut module = Vec::new();
        for child in module_name.named_children(&mut cursor) {
            match child.kind() {
                "import_prefix" => level = node_text(child, source_code).trim().len(),
                "dotted_name" => module = split_path(&node_text(child, source_code), "."),
                _ => {}
            }
        }
        (level, module)
    } else {
        (0, split_path(&node_text(module_name, source_code), "."))
    };

    let module_path = |wildcard: bool| ImportPath {
        relative_level,
        wildcard,
        minimum_segments: module.len(),
        ..ImportPath::absolute(module.clone())
    };
    let mut paths = Vec::new();
    let mut cursor = statement.walk();
    for name in statement.children_by_field_name("name", &mut cursor) {
        let imported = imported_name(name, source_code);
        let mut path = module_path(false);
        path.segments.extend(imported.segments);
        path.alias = imported.alias;
        paths.push(path);
    }
    let mut cursor = statement.walk();
    if statement
        .named_children(&mut cursor)
        .any(|child| child.kind() == "wildcard_import")
    {
        paths.push(module_path(true));
    }
    if paths.is_empty() {
        paths.push(module_path(false));
    }
    Some(Import {
        text: node_text(module_name, source_code),
        kind: DependencyKind::FromImport,
        paths,
    })
}

/// Complexity rules: functions and lambdas; `if`/`elif`, loops, `except`,
/// conditional expressions, comprehension filters, `match`, `and`, `or`.
pub(super) const COMPLEXITY: Rules = Rules {
    construct: complexity_construct,
    function_name: |node, source_code| {
        (node.kind() == "function_definition")
            .then(|| field_text(node, "name", source_code))
            .flatten()
    },
    container_name: |node, source_code| match node.kind() {
        "class_definition" | "function_definition" => field_text(node, "name", source_code),
        _ => None,
    },
    anonymous_name: "<lambda>",
    separator: ".",
};

fn complexity_construct(node: Node, source_code: &[u8]) -> Construct {
    match node.kind() {
        "function_definition" | "lambda" => Construct::Function,
        "if_statement"
        | "for_statement"
        | "while_statement"
        | "except_clause"
        | "conditional_expression"
        | "if_clause" => Construct::Structure { decisions: 1 },
        "elif_clause" => Construct::ElseIf,
        // Also the `else` of loops and `try`.
        "else_clause" => Construct::Else,
        "boolean_operator" => logical_operator(node, &["and", "or"], source_code),
        // Every `case` but the catch-all `case _:` is a decision.
        "match_statement" => Construct::Structure {
            decisions: node.child_by_field_name("body").map_or(0, |body| {
                let mut cursor = body.walk();
                body.named_children(&mut cursor)
                    .filter(|clause| {
                        clause.kind() == "case_clause" && !is_catch_all(*clause, source_code)
                    })
                    .count()
            }),
        },
        _ => Construct::Ignore,
    }
}

/// `case _:` without a guard.
fn is_catch_all(clause: Node, source_code: &[u8]) -> bool {
    let mut cursor = clause.walk();
    clause.child_by_field_name("guard").is_none()
        && clause.named_children(&mut cursor).any(|child| {
            child.kind() == "case_pattern" && node_text(child, source_code).trim() == "_"
        })
}

#[cfg(test)]
mod tests {
    use crate::analysis::{ImportPath, Language};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;

    /// A path at `level` whose first `minimum` segments must be modules.
    fn path(level: usize, segments: &[&str], minimum: usize) -> ImportPath {
        ImportPath {
            relative_level: level,
            minimum_segments: minimum,
            ..ImportPath::absolute(
                segments
                    .iter()
                    .map(|segment| (*segment).to_owned())
                    .collect(),
            )
        }
    }

    #[test]
    fn import_texts_match_the_original_parser() {
        let source_code =
            "import os, numpy as np\nfrom a.b import c\nif TYPE_CHECKING:\n    from . import d\n";
        let analysis = analyze_file(Language::Python, source_code.as_bytes(), "p/file.py");
        let imports: Vec<(&str, DependencyKind)> = analysis
            .imports
            .iter()
            .map(|import| (import.text.as_str(), import.kind))
            .collect();
        assert_eq!(
            imports,
            [
                ("os", DependencyKind::Import),
                ("numpy as np", DependencyKind::Import),
                ("a.b", DependencyKind::FromImport),
                (".", DependencyKind::FromImport)
            ]
        );
        assert_eq!(
            analysis.imports[1].paths,
            [ImportPath {
                alias: Some("np".to_owned()),
                ..path(0, &["numpy"], 1)
            }]
        );
        assert_eq!(analysis.imports[2].paths, [path(0, &["a", "b", "c"], 2)]);
        assert_eq!(analysis.imports[3].paths, [path(1, &["d"], 0)]);
    }

    #[test]
    fn top_level_declarations() {
        let source_code = "class A:\n    inner = 1\n@decorator\ndef f():\n    local = 2\nX = 1\na, b = 1, 2\nY: int = 3\nif True:\n    hidden = 4\n";
        let analysis = analyze_file(Language::Python, source_code.as_bytes(), "m.py");
        assert_eq!(analysis.declarations, ["A", "f", "X", "a", "b", "Y"]);
    }

    #[test]
    fn relative_and_wildcard_from_imports() {
        let source_code = "from ..x.y import a, b as c\nfrom .m import *\n";
        let analysis = analyze_file(Language::Python, source_code.as_bytes(), "p/q/file.py");
        assert_eq!(
            analysis.imports[0].paths,
            [
                path(2, &["x", "y", "a"], 2),
                ImportPath {
                    alias: Some("c".to_owned()),
                    ..path(2, &["x", "y", "b"], 2)
                }
            ]
        );
        assert_eq!(
            analysis.imports[1].paths,
            [ImportPath {
                wildcard: true,
                ..path(1, &["m"], 1)
            }]
        );
    }
}
