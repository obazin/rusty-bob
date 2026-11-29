//! How strongly function signatures are typed, from the syntax tree.
//!
//! The engine is language-independent; each language says through a
//! [`TypingRules`] table which nodes are signatures, what their slots are
//! annotated with, which types switch checking off, which functions other
//! files can call, and which constructs override the checker.

use tree_sitter::Node;

use super::complexity::{Rules, qualified_name};
use super::{Visit, node_text, visit_descendants};
use crate::analysis::{EscapeHatch, TypingMetrics, WeakSlot, Weakness};

/// What a slot's type comes from.
pub(super) enum Annotation<'tree> {
    /// A type written in the source.
    Written(Node<'tree>),
    /// No type, and none inferred: the checker knows nothing of it.
    Missing,
    /// No type written, but the language infers one: a TypeScript default
    /// value or function body, a Rust function returning `()`.
    Inferred,
}

/// A parameter or return type position.
pub(super) struct Slot<'tree> {
    /// The parameter as written; `None` for the return type.
    pub(super) parameter: Option<String>,
    pub(super) annotation: Annotation<'tree>,
}

impl<'tree> Slot<'tree> {
    pub(super) fn parameter(node: Node, source_code: &[u8], annotation: Annotation<'tree>) -> Self {
        Self {
            parameter: Some(node_text(node, source_code)),
            annotation,
        }
    }

    pub(super) fn return_type(annotation: Annotation<'tree>) -> Self {
        Self {
            parameter: None,
            annotation,
        }
    }
}

/// How one language annotates function signatures.
pub(super) struct TypingRules {
    /// The slots of a function whose signature counts; `None` for any other node.
    pub(super) signature: for<'tree> fn(Node<'tree>, &[u8]) -> Option<Vec<Slot<'tree>>>,
    /// Whether a written type switches checking off, alone or inside another type.
    pub(super) is_dynamic: fn(Node, &[u8]) -> bool,
    /// Whether other files can call the function.
    pub(super) is_public: fn(Node, &[u8]) -> bool,
    /// The kind of escape hatch a node is, if it is one.
    pub(super) escape_hatch: fn(Node, &[u8]) -> Option<&'static str>,
}

/// The signatures and escape hatches below `root`, with functions named by `naming`.
pub(super) fn measure_typing(
    root: Node,
    source_code: &[u8],
    rules: &TypingRules,
    naming: &Rules,
) -> TypingMetrics {
    let mut metrics = TypingMetrics::default();
    visit_descendants(root, |node| {
        if !node.is_named() {
            return Visit::Descend;
        }
        let line = node.start_position().row + 1;
        if let Some(kind) = (rules.escape_hatch)(node, source_code) {
            metrics.escape_hatches.push(EscapeHatch {
                line,
                kind: kind.to_owned(),
            });
        }
        let Some(slots) = (rules.signature)(node, source_code) else {
            return Visit::Descend;
        };
        let public = (rules.is_public)(node, source_code);
        metrics.slot_count += slots.len();
        if public {
            metrics.public_slot_count += slots.len();
        }
        let mut function = None;
        for slot in slots {
            let weakness = match slot.annotation {
                Annotation::Missing => Weakness::Missing,
                Annotation::Written(written) if (rules.is_dynamic)(written, source_code) => {
                    Weakness::Dynamic
                }
                Annotation::Written(_) | Annotation::Inferred => continue,
            };
            metrics.weak_slots.push(WeakSlot {
                function: function
                    .get_or_insert_with(|| qualified_name(node, source_code, naming))
                    .clone(),
                line,
                parameter: slot.parameter,
                weakness,
                public,
            });
        }
        Visit::Descend
    });
    metrics
}

/// Whether `root` or one of its descendants satisfies `predicate`.
pub(super) fn contains(root: Node, predicate: impl Fn(Node) -> bool) -> bool {
    if predicate(root) {
        return true;
    }
    let mut found = false;
    visit_descendants(root, |node| {
        if found || predicate(node) {
            found = true;
            Visit::Skip
        } else {
            Visit::Descend
        }
    });
    found
}

/// Whether `root` is, or contains, a node of `kind` whose text is `text`.
pub(super) fn contains_named(root: Node, kind: &str, text: &str, source_code: &[u8]) -> bool {
    contains(root, |node| {
        node.kind() == kind && node_text(node, source_code) == text
    })
}

/// The `parameters` field's named children, comments left out.
pub(super) fn parameters<'tree>(function: Node<'tree>) -> Vec<Node<'tree>> {
    let Some(parameters) = function.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut cursor = parameters.walk();
    parameters
        .named_children(&mut cursor)
        .filter(|parameter| !parameter.kind().contains("comment"))
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::analysis::{Language, TypingMetrics, Weakness};
    use crate::language::analyze_file;

    fn typing(language: Language, source_code: &str) -> TypingMetrics {
        analyze_file(language, source_code.as_bytes(), "file")
            .typing
            .expect("a typed language")
    }

    /// `(function, parameter or "->", weakness, public)` of every weak slot.
    fn weak(metrics: &TypingMetrics) -> Vec<(String, String, Weakness, bool)> {
        metrics
            .weak_slots
            .iter()
            .map(|slot| {
                (
                    slot.function.clone(),
                    slot.parameter.clone().unwrap_or_else(|| "->".to_owned()),
                    slot.weakness,
                    slot.public,
                )
            })
            .collect()
    }

    fn slot(
        function: &str,
        parameter: &str,
        weakness: Weakness,
        public: bool,
    ) -> (String, String, Weakness, bool) {
        (function.to_owned(), parameter.to_owned(), weakness, public)
    }

    fn hatches(metrics: &TypingMetrics) -> Vec<&str> {
        metrics
            .escape_hatches
            .iter()
            .map(|hatch| hatch.kind.as_str())
            .collect()
    }

    use Weakness::{Dynamic, Missing};

    #[test]
    fn python_missing_annotations_and_any() {
        let metrics = typing(
            Language::Python,
            r#"
def load(path, retries: int = 3, *args, **options: Dict[str, typing.Any]) -> Any:
    value = cast(int, path)  # type: ignore
    def inner(x): return x
    return lambda y: y

class Store:
    def __init__(self, root: str):
        pass
    @staticmethod
    def make(cls_name: str) -> "Store": ...
    def _hidden(self, key): ...

class _Private:
    def visible(self) -> None: ...
"#,
        );
        assert_eq!(
            weak(&metrics),
            [
                slot("load", "path", Missing, true),
                slot("load", "*args", Missing, true),
                slot("load", "**options: Dict[str, typing.Any]", Dynamic, true),
                slot("load", "->", Dynamic, true),
                slot("load.inner", "x", Missing, false),
                slot("load.inner", "->", Missing, false),
                slot("Store._hidden", "key", Missing, false),
                slot("Store._hidden", "->", Missing, false),
            ]
        );
        // load 5, inner 2, __init__ 2, make 2, _hidden 2, visible 1; `self` is not a slot.
        assert_eq!((metrics.slot_count, metrics.public_slot_count), (14, 9));
        assert_eq!(hatches(&metrics), ["cast", "type: ignore"]);
    }

    #[test]
    fn java_object_and_casts() {
        let metrics = typing(
            Language::Java,
            r#"
class Registry {
    public Object find(String key, Map<String, Object> options, int... ids) {
        String name = (String) options.get(key);
        int count = (int) 2.5;
        return name;
    }
    @SuppressWarnings("unchecked")
    private void store(Object value) {}
    Registry(Object seed) {}
    Runnable task() { return new Runnable() { public void run(Object ignored) {} }; }
}
interface Source { Object next(); }
"#,
        );
        assert_eq!(
            weak(&metrics),
            [
                slot(
                    "Registry.find",
                    "Map<String, Object> options",
                    Dynamic,
                    true
                ),
                slot("Registry.find", "->", Dynamic, true),
                slot("Registry.store", "Object value", Dynamic, false),
                slot("Registry.Registry", "Object seed", Dynamic, true),
                slot("Registry.task.run", "Object ignored", Dynamic, false),
                slot("Source.next", "->", Dynamic, true),
            ]
        );
        assert_eq!(hatches(&metrics), ["reference cast", "unchecked"]);
    }

    #[test]
    fn typescript_implicit_any_explicit_any_and_inference() {
        let metrics = typing(
            Language::TypeScript,
            r#"
export function parse(text, limit = 10, { strict }, ...rest): Promise<any> {
    const value = text as any;
    // @ts-ignore
    return [1].map((item) => item * value!);
}
class Cache {
    constructor(size: number) {}
    get(key: string) { return null; }
    private evict(entry) {}
    #drop(entry) {}
}
const handler = (event) => event;
const typed: Handler = (event) => event;
export { Cache };
export interface Shape { area(scale): any; }
declare function legacy(input: string);
"#,
        );
        assert_eq!(
            weak(&metrics),
            [
                slot("parse", "text", Missing, true),
                slot("parse", "{ strict }", Missing, true),
                slot("parse", "...rest", Missing, true),
                slot("parse", "->", Dynamic, true),
                slot("Cache.evict", "entry", Missing, false),
                slot("Cache.#drop", "entry", Missing, false),
                slot("handler", "event", Missing, false),
                slot("Shape.area", "scale", Missing, true),
                slot("Shape.area", "->", Dynamic, true),
                slot("legacy", "->", Missing, true),
            ]
        );
        assert_eq!(
            hatches(&metrics),
            // `value!` is about nullability: not an escape hatch.
            ["as any", "ts-ignore"]
        );
    }

    #[test]
    fn rust_is_typed_except_for_any() {
        let metrics = typing(
            Language::Rust,
            r#"
pub fn store(&self, value: Box<dyn Any>, key: &str) {}
fn peek(value: &dyn std::any::Any) -> Option<u8> { unsafe { std::mem::transmute(value) } }
pub trait Plugin { fn state(&self) -> Box<dyn Any + Send>; }
impl Plugin for Engine { fn state(&self) -> Box<dyn Any + Send> { todo!() } }
fn run() { let apply = |x| x; }
mod tests { impl Plugin for Fake { fn state(&self) -> Box<dyn Any + Send> { todo!() } } }
"#,
        );
        assert_eq!(
            weak(&metrics),
            [
                slot("store", "value: Box<dyn Any>", Dynamic, true),
                slot("peek", "value: &dyn std::any::Any", Dynamic, false),
                slot("Plugin::state", "->", Dynamic, true),
                slot("Engine::state", "->", Dynamic, true),
                slot("tests::Fake::state", "->", Dynamic, false),
            ]
        );
        // store 3 (unit return included), peek 2, three `state` 1 each, run 1.
        assert_eq!((metrics.slot_count, metrics.public_slot_count), (9, 5));
        assert_eq!(hatches(&metrics), ["transmute"]);
    }

    #[test]
    fn javascript_is_not_measured() {
        let analysis = analyze_file(Language::JavaScript, b"function f(a) {}", "a.js");
        assert_eq!(analysis.typing, None);
    }
}
