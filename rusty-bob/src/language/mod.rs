//! Source code analysis, one tree-sitter grammar per language.

mod complexity;
mod duplication;
mod html;
mod java;
mod javascript;
mod jsx;
mod markup;
mod python;
mod rust;
mod svelte;
mod typing;

use tree_sitter::{Node, Parser};

use crate::analysis::{FileAnalysis, Language};

/// A grammar, and the rules analysing code written in it. A file's
/// [`Language`] decides its syntax, except for a Svelte component, whose
/// scripts are JavaScript or TypeScript.
#[derive(Clone, Copy)]
enum Syntax {
    Java,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Rust,
}

impl Syntax {
    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
        }
    }
}

/// Parses `source_code` and records its imports, declarations, type usages,
/// the size and complexity of each function, in document order, and how
/// strongly its function signatures are typed.
///
/// `path` should be relative to the analysed root with `/` separators, since
/// [`crate::resolve_dependencies`] resolves relative imports against it.
/// Source code that does not parse cleanly still yields whatever tree-sitter
/// could recover. Only the `<script>` blocks of a Svelte component are
/// analysed, with lines counted from the top of the component.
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
        component_usages: Vec::new(),
        components: Vec::new(),
        fingerprints: Vec::new(),
        executable: source_code.starts_with(b"#!"),
    };
    let (syntax, included_ranges) = match language {
        Language::Java => (Syntax::Java, Vec::new()),
        Language::JavaScript => (Syntax::JavaScript, Vec::new()),
        Language::TypeScript => (Syntax::TypeScript, Vec::new()),
        Language::Tsx => (Syntax::Tsx, Vec::new()),
        Language::Python => (Syntax::Python, Vec::new()),
        Language::Rust => (Syntax::Rust, Vec::new()),
        Language::Html => {
            html::analyze(source_code, &mut analysis);
            return analysis;
        }
        Language::Svelte => {
            // Importing a component takes its default export.
            analysis.declarations.push("default".to_owned());
            let component = svelte::parse(source_code);
            svelte::analyze_markup(&component, source_code, &mut analysis);
            let scripts = component.scripts;
            if scripts.ranges.is_empty() {
                return analysis;
            }
            let syntax = match scripts.typescript {
                true => Syntax::TypeScript,
                false => Syntax::JavaScript,
            };
            (syntax, scripts.ranges)
        }
    };
    let mut parser = Parser::new();
    parser
        .set_language(&syntax.grammar())
        .expect("bundled grammars are ABI-compatible with the tree-sitter runtime");
    parser
        .set_included_ranges(&included_ranges)
        .expect("script ranges are ordered and do not overlap");
    let Some(tree) = parser.parse(source_code, None) else {
        return analysis;
    };
    let root = tree.root_node();
    match syntax {
        Syntax::Java => java::analyze(root, source_code, &mut analysis),
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Tsx => {
            javascript::analyze(root, source_code, &mut analysis);
            if language == Language::Svelte {
                svelte::mark_script_bindings(&mut analysis);
            } else {
                jsx::analyze(root, source_code, &mut analysis);
            }
        }
        Syntax::Python => python::analyze(root, source_code, &mut analysis),
        Syntax::Rust => rust::analyze(root, source_code, &mut analysis),
    }
    let complexity_rules = match syntax {
        Syntax::Java => &java::COMPLEXITY,
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Tsx => &javascript::COMPLEXITY,
        Syntax::Python => &python::COMPLEXITY,
        Syntax::Rust => &rust::COMPLEXITY,
    };
    analysis.functions = complexity::measure_functions(root, source_code, complexity_rules);
    let typing_rules = match syntax {
        Syntax::Java => Some(&java::TYPING),
        Syntax::JavaScript => None,
        Syntax::TypeScript | Syntax::Tsx => Some(&javascript::TYPING),
        Syntax::Python => Some(&python::TYPING),
        Syntax::Rust => Some(&rust::TYPING),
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
