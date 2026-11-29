use tree_sitter::Node;

use super::{Visit, node_text, split_path, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath};
use crate::dependency::DependencyKind;

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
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

#[cfg(test)]
mod tests {
    use crate::analysis::ImportPath;
    use crate::dependency::DependencyKind;
    use crate::language::{Language, analyze_file};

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
