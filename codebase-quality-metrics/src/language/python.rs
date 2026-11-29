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
            let mut cursor = node.walk();
            for name in node.named_children(&mut cursor) {
                // Aliased imports keep their full text (`numpy as np`), as before.
                dependencies.push(Dependency::new(
                    file_path,
                    node_text(name, source_code),
                    DependencyKind::Import,
                ));
            }
            Visit::Skip
        }
        "import_from_statement" => {
            if let Some(module_name) = node.child_by_field_name("module_name") {
                dependencies.push(Dependency::new(
                    file_path,
                    node_text(module_name, source_code),
                    DependencyKind::FromImport,
                ));
            }
            Visit::Skip
        }
        _ => Visit::Descend,
    });
}

#[cfg(test)]
mod tests {
    use crate::dependency::{Dependency, DependencyKind};
    use crate::language::{Language, extract_dependencies};

    #[test]
    fn output_matches_the_original_parser() {
        let source_code =
            "import os, numpy as np\nfrom a.b import c\nif TYPE_CHECKING:\n    from . import d\n";
        assert_eq!(
            extract_dependencies(Language::Python, source_code.as_bytes(), "/p/file"),
            [
                Dependency::new("/p/file", "os", DependencyKind::Import),
                Dependency::new("/p/file", "numpy as np", DependencyKind::Import),
                Dependency::new("/p/file", "a.b", DependencyKind::FromImport),
                Dependency::new("/p/file", ".", DependencyKind::FromImport),
            ]
        );
    }
}
