use tree_sitter::Node;

use super::{Visit, node_text, type_identifiers_below, visit_descendants};
use crate::dependency::{Dependency, DependencyKind};

pub(super) fn extract(
    root: Node,
    source_code: &[u8],
    file_path: &str,
    dependencies: &mut Vec<Dependency>,
) {
    visit_descendants(root, |node| match node.kind() {
        "import_declaration" => {
            if let Some(target) = import_target(node, source_code) {
                dependencies.push(Dependency::new(file_path, target, DependencyKind::Import));
            }
            Visit::Skip
        }
        "class_declaration" | "interface_declaration" => {
            if let Some(name) = node.child_by_field_name("name") {
                let class_name = node_text(name, source_code);
                // A Java class name is an `identifier`, never a `type_identifier`,
                // so there is no self-reference to exclude.
                for type_identifier in type_identifiers_below(node, None) {
                    dependencies.push(Dependency::new(
                        class_name.as_str(),
                        node_text(type_identifier, source_code),
                        DependencyKind::TypeUsage,
                    ));
                }
            }
            Visit::Skip
        }
        _ => Visit::Descend,
    });
}

/// The imported name, e.g. `java.util.List`, or `java.util.*` for on-demand imports.
///
/// The grammar has no field on `import_declaration`; the name is its
/// `scoped_identifier` or `identifier` child, optionally followed by `asterisk`.
fn import_target(declaration: Node, source_code: &[u8]) -> Option<String> {
    let mut cursor = declaration.walk();
    let mut name = None;
    let mut on_demand = false;
    for child in declaration.named_children(&mut cursor) {
        match child.kind() {
            "scoped_identifier" | "identifier" => name = Some(node_text(child, source_code)),
            "asterisk" => on_demand = true,
            _ => {}
        }
    }
    name.map(|name| if on_demand { format!("{name}.*") } else { name })
}

#[cfg(test)]
mod tests {
    use crate::dependency::{Dependency, DependencyKind};
    use crate::language::{Language, extract_dependencies};

    fn extract(source_code: &str) -> Vec<Dependency> {
        extract_dependencies(Language::Java, source_code.as_bytes(), "src/A.java")
    }

    #[test]
    fn imports_have_their_name_as_target() {
        let dependencies = extract(
            "import java.util.List;\nimport static org.junit.Assert.*;\nimport java.io.*;\nimport Single;\n",
        );
        let targets: Vec<&str> = dependencies
            .iter()
            .map(|dependency| dependency.target.as_str())
            .collect();
        assert_eq!(
            targets,
            [
                "java.util.List",
                "org.junit.Assert.*",
                "java.io.*",
                "Single"
            ]
        );
        assert!(dependencies.iter().all(|dependency| {
            dependency.source == "src/A.java" && dependency.kind == DependencyKind::Import
        }));
    }

    #[test]
    fn class_bodies_yield_type_usages() {
        let dependencies =
            extract("class A extends Base { B b; List<C> c; }\ninterface I { D run(); }");
        let usages: Vec<(&str, &str)> = dependencies
            .iter()
            .filter(|dependency| dependency.kind == DependencyKind::TypeUsage)
            .map(|dependency| (dependency.source.as_str(), dependency.target.as_str()))
            .collect();
        assert_eq!(
            usages,
            [
                ("A", "Base"),
                ("A", "B"),
                ("A", "List"),
                ("A", "C"),
                ("I", "D")
            ]
        );
    }
}
