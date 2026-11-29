use tree_sitter::Node;

use super::complexity::{
    Construct, Rules, count_children, field_text, has_child_of_kind, logical_operator,
};
use super::typing::{Annotation, Slot, TypingRules, contains, contains_named, parameters};
use super::{node_text, split_path, type_identifiers_below};
use crate::analysis::{FileAnalysis, Import, ImportPath, TypeUsage};
use crate::dependency::DependencyKind;

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    // Inline modules (`mod tests { … }`) change what `self` and `super` mean,
    // so the walk carries the inline module path of every node as an index
    // into `inline_modules`.
    let mut inline_modules: Vec<Vec<String>> = vec![Vec::new()];
    let mut pending: Vec<(Node, usize)> = Vec::new();
    push_children_reversed(root, 0, &mut pending);

    while let Some((node, module)) = pending.pop() {
        match node.kind() {
            "use_declaration" => {
                if let Some(argument) = node.child_by_field_name("argument") {
                    let mut paths = Vec::new();
                    expand_use_tree(argument, &[], source_code, &mut paths);
                    for path in &mut paths {
                        path.segments = relative_to_file(
                            std::mem::take(&mut path.segments),
                            &inline_modules[module],
                        );
                    }
                    // `pub use` (any visibility) at file level re-exports
                    // the names from this file's module.
                    let mut cursor = node.walk();
                    let public = node
                        .children(&mut cursor)
                        .any(|child| child.kind() == "visibility_modifier");
                    let kind = if public && inline_modules[module].is_empty() {
                        DependencyKind::ReExport
                    } else {
                        DependencyKind::Use
                    };
                    analysis.imports.push(Import {
                        text: node_text(argument, source_code),
                        kind,
                        paths,
                    });
                }
            }
            "mod_item" => {
                let Some(name) = node.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name, source_code);
                match node.child_by_field_name("body") {
                    Some(body) => {
                        let mut path = inline_modules[module].clone();
                        path.push(name);
                        inline_modules.push(path);
                        push_children_reversed(body, inline_modules.len() - 1, &mut pending);
                    }
                    // `mod a;` declares the child module file `a.rs` or `a/mod.rs`.
                    None => analysis.imports.push(Import {
                        paths: vec![ImportPath::absolute(relative_to_file(
                            vec!["self".to_owned(), name.clone()],
                            &inline_modules[module],
                        ))],
                        text: name,
                        kind: DependencyKind::ModuleDeclaration,
                    }),
                }
            }
            "struct_item" | "enum_item" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let item_name = node_text(name, source_code);
                    if is_top_level(node) {
                        analysis.declarations.push(item_name.clone());
                    }
                    // The item's own name is a `type_identifier` too; skipping that
                    // node avoids a spurious `Item → Item` usage, while a genuine
                    // self-reference such as `Box<Item>` in a field is still kept.
                    for type_identifier in type_identifiers_below(node, Some(name)) {
                        analysis.type_usages.push(TypeUsage {
                            declaring_type: item_name.clone(),
                            used_type: relative_to_file(
                                used_type_path(type_identifier, source_code),
                                &inline_modules[module],
                            ),
                        });
                    }
                }
            }
            kind => {
                if matches!(
                    kind,
                    "trait_item"
                        | "type_item"
                        | "union_item"
                        | "function_item"
                        | "const_item"
                        | "static_item"
                ) && is_top_level(node)
                    && let Some(name) = node.child_by_field_name("name")
                {
                    analysis.declarations.push(node_text(name, source_code));
                }
                push_children_reversed(node, module, &mut pending);
            }
        }
    }
}

/// Declared directly in the file's module, not in an inline module or a function body.
fn is_top_level(node: Node) -> bool {
    node.parent()
        .is_some_and(|parent| parent.kind() == "source_file")
}

fn push_children_reversed<'tree>(
    node: Node<'tree>,
    module: usize,
    pending: &mut Vec<(Node<'tree>, usize)>,
) {
    let mut cursor = node.walk();
    let start = pending.len();
    pending.extend(node.children(&mut cursor).map(|child| (child, module)));
    pending[start..].reverse();
}

/// `Transport` → `["Transport"]`; the name of `usb::Transport` → `["usb", "Transport"]`.
fn used_type_path(type_identifier: Node, source_code: &[u8]) -> Vec<String> {
    if let Some(parent) = type_identifier.parent()
        && parent.kind() == "scoped_type_identifier"
        && parent
            .child_by_field_name("name")
            .is_some_and(|name| name.id() == type_identifier.id())
    {
        return split_path(&node_text(parent, source_code), "::");
    }
    vec![node_text(type_identifier, source_code)]
}

/// Expands a use tree into one path per imported name:
/// `crate::m::{self, a, b as c, d::*}` → `crate::m`, `crate::m::a`, `crate::m::b` (as `c`), `crate::m::d::*`.
fn expand_use_tree(node: Node, prefix: &[String], source_code: &[u8], paths: &mut Vec<ImportPath>) {
    let with_prefix = |text: &str| {
        let mut segments = prefix.to_vec();
        segments.extend(split_path(text, "::"));
        segments
    };
    match node.kind() {
        "scoped_use_list" => {
            let next_prefix = match node.child_by_field_name("path") {
                Some(path) => with_prefix(&node_text(path, source_code)),
                None => prefix.to_vec(),
            };
            if let Some(list) = node.child_by_field_name("list") {
                expand_use_tree(list, &next_prefix, source_code, paths);
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "self" {
                    paths.push(ImportPath::absolute(prefix.to_vec()));
                } else {
                    expand_use_tree(child, prefix, source_code, paths);
                }
            }
        }
        "use_as_clause" => {
            let segments = node
                .child_by_field_name("path")
                .map(|path| with_prefix(&node_text(path, source_code)))
                .unwrap_or_else(|| prefix.to_vec());
            let alias = node
                .child_by_field_name("alias")
                .map(|alias| node_text(alias, source_code))
                .filter(|alias| alias != "_");
            paths.push(ImportPath {
                alias,
                ..ImportPath::absolute(segments)
            });
        }
        "use_wildcard" => {
            let text = node_text(node, source_code);
            paths.push(ImportPath {
                wildcard: true,
                ..ImportPath::absolute(with_prefix(text.trim_end_matches('*')))
            });
        }
        "comment" | "line_comment" | "block_comment" => {}
        _ => paths.push(ImportPath::absolute(with_prefix(&node_text(
            node,
            source_code,
        )))),
    }
}

/// Rewrites `self`/`super` paths written inside inline modules so they are
/// relative to the file's own module: inside `mod tests`, `super::*` becomes `self::*`.
fn relative_to_file(segments: Vec<String>, inline_module: &[String]) -> Vec<String> {
    if inline_module.is_empty() {
        return segments;
    }
    match segments.first().map(String::as_str) {
        Some("self") => ["self".to_owned()]
            .into_iter()
            .chain(inline_module.iter().cloned())
            .chain(segments.into_iter().skip(1))
            .collect(),
        Some("super") => {
            let supers = segments
                .iter()
                .take_while(|segment| *segment == "super")
                .count();
            let rest = segments.into_iter().skip(supers);
            if supers <= inline_module.len() {
                ["self".to_owned()]
                    .into_iter()
                    .chain(
                        inline_module[..inline_module.len() - supers]
                            .iter()
                            .cloned(),
                    )
                    .chain(rest)
                    .collect()
            } else {
                std::iter::repeat_n("super".to_owned(), supers - inline_module.len())
                    .chain(rest)
                    .collect()
            }
        }
        _ => segments,
    }
}

/// Complexity rules: functions and closures; `if`/`if let`, loops, `match`, `&&`, `||`.
pub(super) const COMPLEXITY: Rules = Rules {
    construct: complexity_construct,
    function_name: |node, source_code| {
        matches!(node.kind(), "function_item" | "function_signature_item")
            .then(|| field_text(node, "name", source_code))
            .flatten()
    },
    container_name: |node, source_code| match node.kind() {
        // `impl<'a> Parser<'a>` contributes `Parser`, without its generic parameters.
        "impl_item" => field_text(node, "type", source_code)
            .map(|text| text.split('<').next().unwrap_or_default().trim().to_owned()),
        "trait_item" | "function_item" | "mod_item" => field_text(node, "name", source_code),
        _ => None,
    },
    anonymous_name: "<closure>",
    separator: "::",
};

fn complexity_construct(node: Node, source_code: &[u8]) -> Construct {
    match node.kind() {
        "function_item" | "closure_expression" => Construct::Function,
        "if_expression"
            if node
                .parent()
                .is_some_and(|parent| parent.kind() == "else_clause") =>
        {
            Construct::ElseIf
        }
        "if_expression" | "while_expression" | "for_expression" => {
            Construct::Structure { decisions: 1 }
        }
        // `loop` has no condition: no decision, but it is a loop to read through.
        "loop_expression" => Construct::Structure { decisions: 0 },
        "else_clause" if has_child_of_kind(node, &["if_expression"]) => Construct::Ignore,
        "else_clause" => Construct::Else,
        // A `match` is exhaustive: n arms are n − 1 decisions.
        "match_expression" => Construct::Structure {
            decisions: node
                .child_by_field_name("body")
                .map_or(0, |body| count_children(body, "match_arm"))
                .saturating_sub(1),
        },
        "binary_expression" => logical_operator(node, &["&&", "||"], source_code),
        "break_expression" | "continue_expression" if has_child_of_kind(node, &["label"]) => {
            Construct::LabelledJump
        }
        _ => Construct::Ignore,
    }
}

/// Typing rules: Rust requires every parameter type and a missing return type
/// is `()`, so only `dyn Any` is weak, alone or inside another type. `self`
/// is not a slot, and closures have none. `pub` functions (any visibility),
/// methods of `pub` traits and trait implementations are public, unless a
/// private inline module (`mod tests`) or a function body encloses them.
pub(super) const TYPING: TypingRules = TypingRules {
    signature,
    is_dynamic: |written, source_code| {
        contains(written, |node| {
            node.kind() == "dynamic_type"
                && contains_named(node, "type_identifier", "Any", source_code)
        })
    },
    is_public,
    escape_hatch,
};

fn signature<'tree>(node: Node<'tree>, source_code: &[u8]) -> Option<Vec<Slot<'tree>>> {
    if !matches!(node.kind(), "function_item" | "function_signature_item") {
        return None;
    }
    let mut slots: Vec<Slot> = parameters(node)
        .into_iter()
        .filter(|parameter| parameter.kind() == "parameter")
        .filter_map(|parameter| {
            let written = parameter.child_by_field_name("type")?;
            Some(Slot::parameter(
                parameter,
                source_code,
                Annotation::Written(written),
            ))
        })
        .collect();
    slots.push(Slot::return_type(
        match node.child_by_field_name("return_type") {
            Some(written) => Annotation::Written(written),
            None => Annotation::Inferred,
        },
    ));
    Some(slots)
}

fn is_public(function: Node, _source_code: &[u8]) -> bool {
    let owner = function
        .parent()
        .filter(|parent| parent.kind() == "declaration_list")
        .and_then(|list| list.parent());
    let visible = has_visibility(function)
        || owner.is_some_and(|owner| match owner.kind() {
            "impl_item" => owner.child_by_field_name("trait").is_some(),
            "trait_item" => has_visibility(owner),
            _ => false,
        });
    let mut ancestor = function.parent();
    while let Some(node) = ancestor {
        match node.kind() {
            "mod_item" if !has_visibility(node) => return false,
            "block" | "function_item" => return false,
            _ => {}
        }
        ancestor = node.parent();
    }
    visible
}

fn has_visibility(item: Node) -> bool {
    let mut cursor = item.walk();
    item.children(&mut cursor)
        .any(|child| child.kind() == "visibility_modifier")
}

/// `transmute` calls, `std::mem::transmute::<A, B>(…)` included.
fn escape_hatch(node: Node, source_code: &[u8]) -> Option<&'static str> {
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node_text(node.child_by_field_name("function")?, source_code);
    let path = function.split("::<").next().unwrap_or_default();
    (path == "transmute" || path.ends_with("::transmute")).then_some("transmute")
}

#[cfg(test)]
mod tests {
    use crate::analysis::{FileAnalysis, ImportPath, Language};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;

    fn analyze(source_code: &str) -> FileAnalysis {
        analyze_file(Language::Rust, source_code.as_bytes(), "src/lib.rs")
    }

    fn segments(text: &str) -> Vec<String> {
        text.split("::").map(str::to_owned).collect()
    }

    fn usages(analysis: &FileAnalysis) -> Vec<(String, String)> {
        analysis
            .type_usages
            .iter()
            .map(|usage| (usage.declaring_type.clone(), usage.used_type.join("::")))
            .collect()
    }

    fn usage(declaring_type: &str, used_type: &str) -> (String, String) {
        (declaring_type.to_owned(), used_type.to_owned())
    }

    #[test]
    fn module_declarations_name_child_modules() {
        let analysis = analyze("mod a;\npub mod b;\nmod inline { mod c; }\nmod d { }");
        let declarations: Vec<(String, DependencyKind)> = analysis
            .imports
            .iter()
            .map(|import| (import.paths[0].segments.join("::"), import.kind))
            .collect();
        assert_eq!(
            declarations,
            [
                ("self::a".to_owned(), DependencyKind::ModuleDeclaration),
                ("self::b".to_owned(), DependencyKind::ModuleDeclaration),
                (
                    "self::inline::c".to_owned(),
                    DependencyKind::ModuleDeclaration
                ),
            ]
        );
    }

    #[test]
    fn public_uses_are_re_exports() {
        let analysis = analyze(
            "pub use crate::m::A;\npub(crate) use b::*;\nuse c::D;\nmod tests { pub use super::*; }",
        );
        let kinds: Vec<DependencyKind> =
            analysis.imports.iter().map(|import| import.kind).collect();
        assert_eq!(
            kinds,
            [
                DependencyKind::ReExport,
                DependencyKind::ReExport,
                DependencyKind::Use,
                DependencyKind::Use
            ]
        );
    }

    #[test]
    fn use_trees_expand_into_one_path_per_name() {
        let analysis = analyze("use crate::m::{self, a, b as c, d::*, e::{f, g}};\nuse std::fmt;");
        assert_eq!(
            analysis.imports[0].text,
            "crate::m::{self, a, b as c, d::*, e::{f, g}}"
        );
        assert_eq!(
            analysis.imports[0].paths,
            [
                ImportPath::absolute(segments("crate::m")),
                ImportPath::absolute(segments("crate::m::a")),
                ImportPath {
                    alias: Some("c".to_owned()),
                    ..ImportPath::absolute(segments("crate::m::b"))
                },
                ImportPath {
                    wildcard: true,
                    ..ImportPath::absolute(segments("crate::m::d"))
                },
                ImportPath::absolute(segments("crate::m::e::f")),
                ImportPath::absolute(segments("crate::m::e::g")),
            ]
        );
        assert_eq!(
            analysis.imports[1].paths,
            [ImportPath::absolute(segments("std::fmt"))]
        );
    }

    #[test]
    fn paths_inside_inline_modules_are_relative_to_the_file() {
        let analysis = analyze(
            "mod tests { use super::*; use super::super::x; mod deeper { use super::super::y; use self::z; } }",
        );
        let paths: Vec<(String, bool)> = analysis
            .imports
            .iter()
            .map(|import| {
                (
                    import.paths[0].segments.join("::"),
                    import.paths[0].wildcard,
                )
            })
            .collect();
        assert_eq!(
            paths,
            [
                ("self".to_owned(), true),
                ("super::x".to_owned(), false),
                ("self::y".to_owned(), false),
                ("self::tests::deeper::z".to_owned(), false),
            ]
        );
    }

    #[test]
    fn items_do_not_depend_on_their_own_name() {
        let analysis = analyze(
            "struct S { x: T, y: Vec<U> }\nenum E { A(F) }\ntrait Tr {}\ntype Alias = u8;\nfn run() { struct Local; }\nconst C: u8 = 1;\nmod inner { pub struct Hidden; }",
        );
        assert_eq!(analysis.declarations, ["S", "E", "Tr", "Alias", "run", "C"]);
        assert_eq!(
            usages(&analysis),
            [
                usage("S", "T"),
                usage("S", "Vec"),
                usage("S", "U"),
                usage("E", "F")
            ]
        );
    }

    #[test]
    fn genuine_self_references_and_qualified_types_are_kept() {
        assert_eq!(
            usages(&analyze(
                "struct Node { next: Option<Box<Node>>, transport: usb::Transport }"
            )),
            [
                usage("Node", "Option"),
                usage("Node", "Box"),
                usage("Node", "Node"),
                usage("Node", "usb::Transport")
            ]
        );
    }
}
