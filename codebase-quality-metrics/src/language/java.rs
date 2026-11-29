use tree_sitter::Node;

use super::{Visit, node_text, split_path, type_identifiers_below, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath, TypeUsage};
use crate::dependency::DependencyKind;

const TYPE_DECLARATIONS: [&str; 5] = [
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "record_declaration",
    "annotation_type_declaration",
];

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if TYPE_DECLARATIONS.contains(&child.kind())
            && let Some(name) = child.child_by_field_name("name")
        {
            analysis.declared_types.push(node_text(name, source_code));
        }
    }

    visit_descendants(root, |node| match node.kind() {
        "package_declaration" => {
            analysis.package = qualified_name(node, source_code);
            Visit::Skip
        }
        "import_declaration" => {
            if let Some(import) = import(node, source_code) {
                analysis.imports.push(import);
            }
            Visit::Skip
        }
        kind if TYPE_DECLARATIONS.contains(&kind) => {
            if let Some(name) = node.child_by_field_name("name") {
                let declaring_type = node_text(name, source_code);
                // A Java type name is an `identifier`, never a `type_identifier`,
                // so there is no self-reference to exclude.
                for type_identifier in type_identifiers_below(node, None) {
                    analysis.type_usages.push(TypeUsage {
                        declaring_type: declaring_type.clone(),
                        used_type: vec![node_text(type_identifier, source_code)],
                    });
                }
            }
            Visit::Skip
        }
        _ => Visit::Descend,
    });
}

/// The `scoped_identifier` or `identifier` child: the dotted name of a package or import.
fn qualified_name(node: Node, source_code: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| matches!(child.kind(), "scoped_identifier" | "identifier"))
        .map(|child| node_text(child, source_code))
}

/// `import a.b.C;`, `import a.b.*;`, `import static a.b.C.member;`.
///
/// The grammar has no field on `import_declaration`: the name is its
/// `scoped_identifier` or `identifier` child, optionally followed by `asterisk`.
fn import(declaration: Node, source_code: &[u8]) -> Option<Import> {
    let name = qualified_name(declaration, source_code)?;
    let mut cursor = declaration.walk();
    let wildcard = declaration
        .named_children(&mut cursor)
        .any(|child| child.kind() == "asterisk");
    Some(Import {
        text: if wildcard {
            format!("{name}.*")
        } else {
            name.clone()
        },
        kind: DependencyKind::Import,
        paths: vec![ImportPath {
            wildcard,
            ..ImportPath::absolute(split_path(&name, "."))
        }],
    })
}

#[cfg(test)]
mod tests {
    use crate::analysis::{FileAnalysis, ImportPath};
    use crate::language::{Language, analyze_file};

    fn analyze(source_code: &str) -> FileAnalysis {
        analyze_file(Language::Java, source_code.as_bytes(), "src/a/A.java")
    }

    fn segments(text: &str) -> Vec<String> {
        text.split('.').map(str::to_owned).collect()
    }

    #[test]
    fn imports_have_their_name_and_path() {
        let analysis = analyze(
            "package a;\nimport java.util.List;\nimport static org.junit.Assert.*;\nimport java.io.*;\nimport Single;\n",
        );
        assert_eq!(analysis.package.as_deref(), Some("a"));
        let texts: Vec<&str> = analysis
            .imports
            .iter()
            .map(|import| import.text.as_str())
            .collect();
        assert_eq!(
            texts,
            [
                "java.util.List",
                "org.junit.Assert.*",
                "java.io.*",
                "Single"
            ]
        );
        assert_eq!(
            analysis.imports[1].paths,
            [ImportPath {
                wildcard: true,
                ..ImportPath::absolute(segments("org.junit.Assert"))
            }]
        );
        assert_eq!(
            analysis.imports[0].paths,
            [ImportPath::absolute(segments("java.util.List"))]
        );
    }

    #[test]
    fn declarations_and_type_usages() {
        let analysis = analyze(
            "class A extends Base { B b; List<C> c; class Inner {} }\ninterface I { D run(); }\nenum E { X; F f; }\nrecord R(G g) {}",
        );
        assert_eq!(analysis.declared_types, ["A", "I", "E", "R"]);
        let usages: Vec<(&str, &str)> = analysis
            .type_usages
            .iter()
            .map(|usage| (usage.declaring_type.as_str(), usage.used_type[0].as_str()))
            .collect();
        assert_eq!(
            usages,
            [
                ("A", "Base"),
                ("A", "B"),
                ("A", "List"),
                ("A", "C"),
                ("I", "D"),
                ("E", "F"),
                ("R", "G")
            ]
        );
    }
}
