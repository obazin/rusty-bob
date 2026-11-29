//! Source code analysis, one tree-sitter grammar per language.

mod complexity;
mod java;
mod javascript;
mod python;
mod rust;
mod typing;

use tree_sitter::{Node, Parser};

use crate::analysis::{FileAnalysis, Language};

/// The tree-sitter grammar parsing `language`.
fn grammar(language: Language) -> tree_sitter::Language {
    match language {
        Language::Java => tree_sitter_java::LANGUAGE.into(),
        Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
    }
}

/// Parses `source_code` and records its imports, declarations, type usages,
/// the size and complexity of each function, in document order, and how
/// strongly its function signatures are typed.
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
        declarations: Vec::new(),
        type_usages: Vec::new(),
        functions: Vec::new(),
        typing: None,
    };
    let mut parser = Parser::new();
    parser
        .set_language(&grammar(language))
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
    let complexity_rules = match language {
        Language::Java => &java::COMPLEXITY,
        Language::JavaScript | Language::TypeScript => &javascript::COMPLEXITY,
        Language::Python => &python::COMPLEXITY,
        Language::Rust => &rust::COMPLEXITY,
    };
    analysis.functions = complexity::measure_functions(root, source_code, complexity_rules);
    let typing_rules = match language {
        Language::Java => Some(&java::TYPING),
        Language::JavaScript => None,
        Language::TypeScript => Some(&javascript::TYPING),
        Language::Python => Some(&python::TYPING),
        Language::Rust => Some(&rust::TYPING),
    };
    analysis.typing = typing_rules
        .map(|rules| typing::measure_typing(root, source_code, rules, complexity_rules));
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
