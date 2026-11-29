//! Source code analysis, one tree-sitter grammar per language.

mod java;
mod javascript;
mod python;
mod rust;

use std::path::Path;

use serde::Serialize;
use tree_sitter::{Node, Parser};

use crate::analysis::FileAnalysis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Java,
    JavaScript,
    TypeScript,
    Python,
    Rust,
}

impl Language {
    /// Maps a file extension, without the leading dot, to a supported language.
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "java" => Some(Self::Java),
            "js" => Some(Self::JavaScript),
            "ts" => Some(Self::TypeScript),
            "py" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    /// Maps a path to a supported language by its extension. Does not touch the filesystem.
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|extension| extension.to_str())
            .and_then(Self::from_extension)
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
        }
    }
}

/// Parses `source_code` and records its imports, declared types and type
/// usages, in document order.
///
/// `path` should be relative to the analysed root with `/` separators, since
/// [`crate::resolve_dependencies`] resolves relative imports against it.
/// Source code that does not parse cleanly still yields whatever tree-sitter
/// could recover.
pub fn analyze_file(language: Language, source_code: &[u8], path: &str) -> FileAnalysis {
    let mut analysis = FileAnalysis {
        path: path.to_owned(),
        language,
        package: None,
        imports: Vec::new(),
        declared_types: Vec::new(),
        type_usages: Vec::new(),
    };
    let mut parser = Parser::new();
    parser
        .set_language(&language.grammar())
        .expect("bundled grammars are ABI-compatible with the tree-sitter runtime");
    let Some(tree) = parser.parse(source_code, None) else {
        return analysis;
    };
    let root = tree.root_node();
    match language {
        Language::Java => java::analyze(root, source_code, &mut analysis),
        Language::JavaScript | Language::TypeScript => {
            javascript::analyze(root, source_code, &mut analysis)
        }
        Language::Python => python::analyze(root, source_code, &mut analysis),
        Language::Rust => rust::analyze(root, source_code, &mut analysis),
    }
    analysis
}

/// What a visitor wants to do with the children of the node it was shown.
enum Visit {
    Descend,
    Skip,
}

/// Pre-order walk over the descendants of `root` (not `root` itself), in document order.
///
/// Iterative rather than recursive so that deeply nested code, such as
/// minified JavaScript, cannot overflow the stack.
fn visit_descendants<'tree>(root: Node<'tree>, mut visitor: impl FnMut(Node<'tree>) -> Visit) {
    let mut pending = Vec::new();
    push_children_reversed(root, &mut pending);
    while let Some(node) = pending.pop() {
        if let Visit::Descend = visitor(node) {
            push_children_reversed(node, &mut pending);
        }
    }
}

fn push_children_reversed<'tree>(node: Node<'tree>, pending: &mut Vec<Node<'tree>>) {
    let mut cursor = node.walk();
    let start = pending.len();
    pending.extend(node.children(&mut cursor));
    pending[start..].reverse();
}

fn node_text(node: Node, source_code: &[u8]) -> String {
    String::from_utf8_lossy(&source_code[node.byte_range()]).into_owned()
}

/// `a.b.c` → `["a", "b", "c"]`, ignoring whitespace and empty segments.
fn split_path(text: &str, separator: &str) -> Vec<String> {
    text.split(separator)
        .map(|segment| segment.split_whitespace().collect::<String>())
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Every `type_identifier` below `declaration`, except `excluded` (the declaration's own name).
fn type_identifiers_below<'tree>(
    declaration: Node<'tree>,
    excluded: Option<Node<'tree>>,
) -> Vec<Node<'tree>> {
    let excluded_id = excluded.map(|node| node.id());
    let mut identifiers = Vec::new();
    visit_descendants(declaration, |node| {
        if node.kind() == "type_identifier" {
            if Some(node.id()) != excluded_id {
                identifiers.push(node);
            }
            Visit::Skip
        } else {
            Visit::Descend
        }
    });
    identifiers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_match_the_original_registry() {
        assert_eq!(Language::from_extension("java"), Some(Language::Java));
        assert_eq!(Language::from_extension("js"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("ts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("py"), Some(Language::Python));
        assert_eq!(Language::from_extension("rs"), Some(Language::Rust));
        assert_eq!(Language::from_extension("tsx"), None);
        assert_eq!(
            Language::from_path(Path::new("src/types.d.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(Language::from_path(Path::new(".py")), None);
    }
}
