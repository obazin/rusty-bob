//! Cyclomatic and cognitive complexity of every function, from the syntax tree.
//!
//! The engine is language-independent; each language maps its syntax nodes
//! to [`Construct`]s through a [`Rules`] table.
//!
//! - Cyclomatic complexity (McCabe) is 1 plus one per decision point: each
//!   `if`/else-if, loop, `catch`, ternary, logical operator (`&&`, `||`, `??`,
//!   `and`, `or`), and each non-default `case` (a Rust `match` adds arms − 1).
//! - Cognitive complexity (SonarSource) adds 1 plus the current nesting depth
//!   for each `if`, loop, `switch`/`match`, `catch` and ternary; a flat 1 for
//!   each `else if`, `else` and labelled `break`/`continue`; and 1 per run of
//!   identical logical operators (`a && b && c` is 1, `a && b || c` is 2).
//!   The body of each such construct is one level deeper.
//!
//! Nested functions, closures and lambdas are measured as functions of their
//! own, and their contents do not count towards the enclosing function.

use tree_sitter::Node;

use super::{Visit, node_text, visit_descendants};
use crate::analysis::FunctionMetrics;

/// What a syntax node means for complexity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Construct {
    /// No effect; its children are examined at the same nesting depth.
    Ignore,
    /// A function, method, closure or lambda: measured on its own.
    Function,
    /// `if`, loop, `switch`/`match`, `catch`, ternary: adds `decisions` to the
    /// cyclomatic complexity, 1 + nesting to the cognitive one, and nests its
    /// body. Its `alternative` children (else branches) stay at its own depth.
    Structure { decisions: usize },
    /// `else if` / `elif`: one decision, a flat cognitive increment, nests its body.
    ElseIf,
    /// `else`: a flat cognitive increment, nests its body.
    Else,
    /// A logical operator: one decision, and a cognitive increment when it
    /// starts a new sequence (its parent is not the same operator).
    Logical(String),
    /// `break`/`continue` to a label: a flat cognitive increment.
    LabelledJump,
}

/// How one language expresses functions and control flow.
pub(super) struct Rules {
    pub(super) construct: fn(Node, &[u8]) -> Construct,
    /// The name of a function node, when it has one.
    pub(super) function_name: fn(Node, &[u8]) -> Option<String>,
    /// The name a node contributes to the functions it contains: a class,
    /// an `impl` block, a module, an enclosing named function.
    pub(super) container_name: fn(Node, &[u8]) -> Option<String>,
    /// Used for functions without a name: `<closure>`, `<lambda>`, `<anonymous>`.
    pub(super) anonymous_name: &'static str,
    /// Between the parts of a qualified name: `::` or `.`.
    pub(super) separator: &'static str,
}

/// Every function below `root`, in document order.
pub(super) fn measure_functions(
    root: Node,
    source_code: &[u8],
    rules: &Rules,
) -> Vec<FunctionMetrics> {
    let mut functions = Vec::new();
    visit_descendants(root, |node| {
        if construct(node, source_code, rules) == Construct::Function {
            functions.push(node);
        }
        Visit::Descend
    });
    functions
        .into_iter()
        .map(|function| {
            let (cyclomatic_complexity, cognitive_complexity) =
                complexity(function, source_code, rules);
            let line = function.start_position().row + 1;
            FunctionMetrics {
                name: qualified_name(function, source_code, rules),
                line,
                length: function.end_position().row + 2 - line,
                cyclomatic_complexity,
                cognitive_complexity,
            }
        })
        .collect()
}

/// The construct of a syntax node. Tokens are never constructs, even when a
/// grammar names a keyword like a node (Python's `lambda`).
fn construct(node: Node, source_code: &[u8], rules: &Rules) -> Construct {
    if node.is_named() {
        (rules.construct)(node, source_code)
    } else {
        Construct::Ignore
    }
}

/// `(cyclomatic, cognitive)` of one function, excluding nested functions.
fn complexity(function: Node, source_code: &[u8], rules: &Rules) -> (usize, usize) {
    let mut cyclomatic = 1;
    let mut cognitive = 0;
    let mut pending: Vec<(Node, usize)> = Vec::new();
    push_children(function, 0, 0, &mut pending);
    while let Some((node, nesting)) = pending.pop() {
        let body_nesting = match &construct(node, source_code, rules) {
            Construct::Function => continue,
            Construct::Ignore => nesting,
            Construct::Structure { decisions } => {
                cyclomatic += decisions;
                cognitive += 1 + nesting;
                nesting + 1
            }
            Construct::ElseIf => {
                cyclomatic += 1;
                cognitive += 1;
                nesting + 1
            }
            Construct::Else => {
                cognitive += 1;
                nesting + 1
            }
            Construct::Logical(operator) => {
                cyclomatic += 1;
                if !continues_sequence(node, operator, source_code, rules) {
                    cognitive += 1;
                }
                nesting
            }
            Construct::LabelledJump => {
                cognitive += 1;
                nesting
            }
        };
        push_children(node, nesting, body_nesting, &mut pending);
    }
    (cyclomatic, cognitive)
}

/// Queues the children of `node`: `alternative` children (else branches)
/// at `nesting`, the others at `body_nesting`.
fn push_children<'tree>(
    node: Node<'tree>,
    nesting: usize,
    body_nesting: usize,
    pending: &mut Vec<(Node<'tree>, usize)>,
) {
    let mut cursor = node.walk();
    let alternatives: Vec<usize> = node
        .children_by_field_name("alternative", &mut cursor)
        .map(|alternative| alternative.id())
        .collect();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let depth = if alternatives.contains(&child.id()) {
            nesting
        } else {
            body_nesting
        };
        pending.push((child, depth));
    }
}

/// Whether the logical operator at `node` continues a run of the same
/// operator (`a && b && c` counts once), looking through parentheses.
fn continues_sequence(node: Node, operator: &str, source_code: &[u8], rules: &Rules) -> bool {
    let mut parent = node.parent();
    while let Some(candidate) =
        parent.filter(|candidate| candidate.kind() == "parenthesized_expression")
    {
        parent = candidate.parent();
    }
    parent.is_some_and(|parent| {
        matches!(construct(parent, source_code, rules), Construct::Logical(parent_operator) if parent_operator == operator)
    })
}

/// The function's own name, prefixed by the names of what encloses it.
pub(super) fn qualified_name(function: Node, source_code: &[u8], rules: &Rules) -> String {
    let mut parts = vec![
        (rules.function_name)(function, source_code)
            .unwrap_or_else(|| rules.anonymous_name.to_owned()),
    ];
    let mut ancestor = function.parent();
    while let Some(node) = ancestor {
        if let Some(name) = (rules.container_name)(node, source_code) {
            parts.push(name);
        }
        ancestor = node.parent();
    }
    parts.reverse();
    parts.join(rules.separator)
}

/// The text of a node's field, if present.
pub(super) fn field_text(node: Node, field: &str, source_code: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .map(|child| node_text(child, source_code))
}

/// The logical operator of a binary expression, if it is one of `operators`.
pub(super) fn logical_operator(node: Node, operators: &[&str], source_code: &[u8]) -> Construct {
    match field_text(node, "operator", source_code) {
        Some(operator) if operators.contains(&operator.as_str()) => Construct::Logical(operator),
        _ => Construct::Ignore,
    }
}

/// Whether `node` is the `alternative` (else branch) of its parent.
pub(super) fn is_alternative_of_parent(node: Node) -> bool {
    node.parent().is_some_and(|parent| {
        let mut cursor = parent.walk();
        parent
            .children_by_field_name("alternative", &mut cursor)
            .any(|alternative| alternative.id() == node.id())
    })
}

/// The named children of `node` whose kind is `kind`.
pub(super) fn count_children(node: Node, kind: &str) -> usize {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() == kind)
        .count()
}

/// Whether `node` has a named child of one of `kinds` (a jump's label).
pub(super) fn has_child_of_kind(node: Node, kinds: &[&str]) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| kinds.contains(&child.kind()))
}

#[cfg(test)]
mod tests {
    use crate::analysis::{FunctionMetrics, Language};
    use crate::language::analyze_file;

    /// `(name, cyclomatic, cognitive)` of every function.
    fn measure(language: Language, source_code: &str) -> Vec<(String, usize, usize)> {
        analyze_file(language, source_code.as_bytes(), "file")
            .functions
            .into_iter()
            .map(|function| {
                (
                    function.name,
                    function.cyclomatic_complexity,
                    function.cognitive_complexity,
                )
            })
            .collect()
    }

    fn function(name: &str, cyclomatic: usize, cognitive: usize) -> (String, usize, usize) {
        (name.to_owned(), cyclomatic, cognitive)
    }

    #[test]
    fn sonar_reference_examples_in_java() {
        let source_code = r#"
class Example {
  int sumOfPrimes(int max) {
    int total = 0;
    OUT: for (int i = 1; i <= max; ++i) {
      for (int j = 2; j < i; ++j) {
        if (i % j == 0) {
          continue OUT;
        }
      }
      total += i;
    }
    return total;
  }
  String getWords(int number) {
    switch (number) {
      case 1: return "one";
      case 2: return "a couple";
      case 3: return "a few";
      default: return "lots";
    }
  }
  int sign(int x) {
    if (x > 0) { return 1; } else if (x < 0) { return -1; } else { return 0; }
  }
  Runnable task() { return () -> { if (ready && !done) {} }; }
}
interface Shape { double area(); }
"#;
        assert_eq!(
            measure(Language::Java, source_code),
            [
                // Published values: cognitive 7 and 1.
                function("Example.sumOfPrimes", 4, 7),
                function("Example.getWords", 4, 1),
                function("Example.sign", 3, 3),
                function("Example.task", 1, 0),
                function("Example.task.<lambda>", 3, 2),
            ]
        );
    }

    #[test]
    fn rust_nesting_else_chains_and_logical_sequences() {
        let source_code = r#"
fn classify(value: i32, flags: &[bool]) -> &'static str {
    if value > 0 && flags.len() > 1 {
        for flag in flags {
            if *flag || value > 10 {
                return "big";
            }
        }
        "positive"
    } else if value < 0 {
        "negative"
    } else {
        match value { 0 => "zero", _ => "other" }
    }
}
impl<'a> Board<'a> {
    fn spin(&self) { 'outer: loop { break 'outer; } }
}
mod tests {
    fn helper() { let pick = |x: bool| if x { 1 } else { 2 }; }
}
"#;
        assert_eq!(
            measure(Language::Rust, source_code),
            [
                function("classify", 8, 12),
                function("Board::spin", 1, 2),
                function("tests::helper", 1, 0),
                function("tests::helper::<closure>", 2, 2),
            ]
        );
    }

    #[test]
    fn python_clauses_comprehensions_and_match() {
        let source_code = r#"
def parse(items):
    for item in items:
        if item and item.valid:
            continue
        elif item is None:
            break
        else:
            pass
    try:
        pass
    except ValueError:
        pass
    return [x for x in items if x]

def kind(value):
    match value:
        case 1:
            return "one"
        case 2:
            return "two"
        case _:
            return "many"
    return lambda x: x if x else None

class Parser:
    def parse(self):
        pass
"#;
        assert_eq!(
            measure(Language::Python, source_code),
            [
                function("parse", 7, 8),
                function("kind", 3, 1),
                function("kind.<lambda>", 2, 1),
                function("Parser.parse", 1, 0),
            ]
        );
    }

    #[test]
    fn typescript_switch_ternaries_labels_and_names() {
        let source_code = r#"
function check(a: number, b?: number): string {
  if (a > 0) {
    return b ?? 0 > 1 ? "x" : "y";
  } else if (a < 0) {
    switch (a) {
      case -1: return "m";
      case -2: return "n";
      default: return "o";
    }
  }
  outer: for (const x of [1]) {
    for (;;) { continue outer; }
  }
  return a && b && a || b ? "p" : "q";
}
const handler = () => 1;
class Store {
  load() { return [1].map(x => x); }
}
"#;
        assert_eq!(
            measure(Language::TypeScript, source_code),
            [
                function("check", 13, 14),
                function("handler", 1, 0),
                function("Store.load", 1, 0),
                function("Store.load.<anonymous>", 1, 0),
            ]
        );
    }

    #[test]
    fn position_and_length() {
        let analysis = analyze_file(
            Language::Rust,
            b"// header\nfn first() {}\n\nfn second() {\n    let x = 1;\n}\n",
            "file.rs",
        );
        let positions: Vec<(&str, usize, usize)> = analysis
            .functions
            .iter()
            .map(
                |FunctionMetrics {
                     name, line, length, ..
                 }| (name.as_str(), *line, *length),
            )
            .collect();
        assert_eq!(positions, [("first", 2, 1), ("second", 4, 3)]);
    }
}
