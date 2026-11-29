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
        "use_declaration" => {
            if let Some(argument) = node.child_by_field_name("argument") {
                dependencies.push(Dependency::new(
                    file_path,
                    node_text(argument, source_code),
                    DependencyKind::Use,
                ));
            }
            Visit::Skip
        }
        "struct_item" | "enum_item" => {
            if let Some(name) = node.child_by_field_name("name") {
                let item_name = node_text(name, source_code);
                // The item's own name is a `type_identifier` too; skipping that
                // node avoids a spurious `Item → Item` edge, while a genuine
                // self-reference such as `Box<Item>` in a field is still kept.
                for type_identifier in type_identifiers_below(node, Some(name)) {
                    dependencies.push(Dependency::new(
                        item_name.as_str(),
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

#[cfg(test)]
mod tests {
    use crate::dependency::DependencyKind;
    use crate::language::{Language, extract_dependencies};

    fn extract(source_code: &str) -> Vec<(String, String, DependencyKind)> {
        extract_dependencies(Language::Rust, source_code.as_bytes(), "src/lib.rs")
            .into_iter()
            .map(|dependency| (dependency.source, dependency.target, dependency.kind))
            .collect()
    }

    fn usage(source: &str, target: &str) -> (String, String, DependencyKind) {
        (
            source.to_owned(),
            target.to_owned(),
            DependencyKind::TypeUsage,
        )
    }

    #[test]
    fn use_declarations_keep_their_argument_text() {
        assert_eq!(
            extract("use crate::{a, b};\nfn f() { use std::fmt; }"),
            [
                (
                    "src/lib.rs".to_owned(),
                    "crate::{a, b}".to_owned(),
                    DependencyKind::Use
                ),
                (
                    "src/lib.rs".to_owned(),
                    "std::fmt".to_owned(),
                    DependencyKind::Use
                )
            ]
        );
    }

    #[test]
    fn items_do_not_depend_on_their_own_name() {
        assert_eq!(
            extract("struct S { x: T, y: Vec<U> }\nenum E { A(F) }"),
            [
                usage("S", "T"),
                usage("S", "Vec"),
                usage("S", "U"),
                usage("E", "F")
            ]
        );
    }

    #[test]
    fn genuine_self_references_are_kept() {
        assert_eq!(
            extract("struct Node { next: Option<Box<Node>> }"),
            [
                usage("Node", "Option"),
                usage("Node", "Box"),
                usage("Node", "Node")
            ]
        );
    }
}
