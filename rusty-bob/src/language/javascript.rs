//! JavaScript analysis, also used for TypeScript (the node kinds involved are shared).

use tree_sitter::Node;

use super::complexity::{
    Construct, Rules, count_children, field_text, has_child_of_kind, logical_operator,
};
use super::typing::{Annotation, Slot, TypingRules, contains_named, parameters};
use super::{Visit, node_text, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath};
use crate::dependency::DependencyKind;

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        declared_names(statement, source_code, &mut analysis.declarations);
    }
    visit_descendants(root, |node| match node.kind() {
        "import_statement" => {
            if let Some(source) = import_source(node) {
                let names = imported_names(node, source_code);
                analysis.imports.push(module_import(
                    source,
                    source_code,
                    DependencyKind::Import,
                    names,
                ));
            }
            Visit::Skip
        }
        "export_statement" => match node.child_by_field_name("source") {
            Some(source) => {
                let names = re_exported_names(node, source_code);
                analysis.imports.push(module_import(
                    source,
                    source_code,
                    DependencyKind::ReExport,
                    names,
                ));
                Visit::Skip
            }
            None => Visit::Descend,
        },
        "call_expression" => {
            if let Some(argument) = required_module(node, source_code) {
                analysis.imports.push(module_import(
                    argument,
                    source_code,
                    DependencyKind::Require,
                    vec![Name::whole_module()],
                ));
            }
            // Calls nest: `wrap(require('a'))`, `describe(() => require('b'))`.
            Visit::Descend
        }
        _ => Visit::Descend,
    });
}

/// One name an import or re-export takes from a module.
struct Name {
    /// The name exported by the module; `None` for the module as a whole.
    item: Option<String>,
    /// The local (or, for a re-export, exported) name, when it differs.
    alias: Option<String>,
    /// `export * from './x'`.
    wildcard: bool,
}

impl Name {
    fn whole_module() -> Self {
        Self {
            item: None,
            alias: None,
            wildcard: false,
        }
    }
}

fn module_import(
    string: Node,
    source_code: &[u8],
    kind: DependencyKind,
    names: Vec<Name>,
) -> Import {
    let specifier = unquote(&node_text(string, source_code)).to_owned();
    let base = specifier_path(&specifier);
    Import {
        paths: names
            .into_iter()
            .map(|name| ImportPath {
                item: name.item,
                alias: name.alias,
                wildcard: name.wildcard,
                ..base.clone()
            })
            .collect(),
        text: specifier,
        kind,
    }
}

/// `import D, { A, B as C } from …` → `default` (as `D`), `A`, `B` (as `C`);
/// `import * as ns from …` and `import './x'` → the whole module.
fn imported_names(statement: Node, source_code: &[u8]) -> Vec<Name> {
    let mut cursor = statement.walk();
    let Some(clause) = statement
        .named_children(&mut cursor)
        .find(|child| child.kind() == "import_clause")
    else {
        return vec![Name::whole_module()];
    };
    let mut names = Vec::new();
    let mut cursor = clause.walk();
    for child in clause.named_children(&mut cursor) {
        match child.kind() {
            "identifier" => names.push(Name {
                item: Some("default".to_owned()),
                alias: Some(node_text(child, source_code)),
                wildcard: false,
            }),
            "namespace_import" => {
                let mut cursor = child.walk();
                let alias = child
                    .named_children(&mut cursor)
                    .next()
                    .map(|identifier| node_text(identifier, source_code));
                names.push(Name {
                    alias,
                    ..Name::whole_module()
                });
            }
            "named_imports" => names.extend(specifiers(child, "import_specifier", source_code)),
            _ => {}
        }
    }
    if names.is_empty() {
        names.push(Name::whole_module());
    }
    names
}

/// `export { A, B as C } from …` → `A`, `B` (exported as `C`);
/// `export * as ns from …` → the whole module as `ns`; `export * from …` → a wildcard.
fn re_exported_names(statement: Node, source_code: &[u8]) -> Vec<Name> {
    let mut cursor = statement.walk();
    for child in statement.named_children(&mut cursor) {
        match child.kind() {
            "export_clause" => return specifiers(child, "export_specifier", source_code),
            "namespace_export" => {
                let mut cursor = child.walk();
                let alias = child
                    .named_children(&mut cursor)
                    .next()
                    .map(|name| unquote(&node_text(name, source_code)).to_owned());
                return vec![Name {
                    alias,
                    ..Name::whole_module()
                }];
            }
            _ => {}
        }
    }
    vec![Name {
        wildcard: true,
        ..Name::whole_module()
    }]
}

/// The `import_specifier`s or `export_specifier`s of a clause, with their aliases.
fn specifiers(clause: Node, kind: &str, source_code: &[u8]) -> Vec<Name> {
    let mut cursor = clause.walk();
    clause
        .named_children(&mut cursor)
        .filter(|child| child.kind() == kind)
        .filter_map(|specifier| {
            let name = specifier.child_by_field_name("name")?;
            Some(Name {
                item: Some(unquote(&node_text(name, source_code)).to_owned()),
                alias: specifier
                    .child_by_field_name("alias")
                    .map(|alias| unquote(&node_text(alias, source_code)).to_owned()),
                wildcard: false,
            })
        })
        .collect()
}

/// Names a top-level statement makes importable from this file:
/// declarations (exported or not), `export { a as b }`, and `default`.
fn declared_names(statement: Node, source_code: &[u8], declarations: &mut Vec<String>) {
    match statement.kind() {
        "export_statement" => {
            if statement.child_by_field_name("source").is_some() {
                return;
            }
            if let Some(declaration) = statement.child_by_field_name("declaration") {
                declared_names(declaration, source_code, declarations);
            }
            let mut cursor = statement.walk();
            for child in statement.children(&mut cursor) {
                match child.kind() {
                    "default" => declarations.push("default".to_owned()),
                    "export_clause" => declarations.extend(
                        specifiers(child, "export_specifier", source_code)
                            .into_iter()
                            .filter_map(|name| name.alias.or(name.item)),
                    ),
                    _ => {}
                }
            }
        }
        "function_declaration"
        | "generator_function_declaration"
        | "function_signature"
        | "class_declaration"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration" => {
            if let Some(name) = statement.child_by_field_name("name") {
                declarations.push(node_text(name, source_code));
            }
        }
        // `namespace A.B { … }` declares `A`; `declare module 'x'` augments
        // another module and declares nothing here.
        "internal_module" | "module" => {
            let name = statement
                .child_by_field_name("name")
                .and_then(|name| match name.kind() {
                    "identifier" => Some(name),
                    "nested_identifier" => leftmost_identifier(name),
                    _ => None,
                });
            if let Some(name) = name {
                declarations.push(node_text(name, source_code));
            }
        }
        // A bare `namespace A { … }` parses as an expression statement;
        // `declare …` wraps any declaration.
        "expression_statement" | "ambient_declaration" => {
            let mut cursor = statement.walk();
            for child in statement.named_children(&mut cursor) {
                declared_names(child, source_code, declarations);
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut cursor = statement.walk();
            for declarator in statement
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "variable_declarator")
            {
                if let Some(name) = declarator
                    .child_by_field_name("name")
                    .filter(|name| name.kind() == "identifier")
                {
                    declarations.push(node_text(name, source_code));
                }
            }
        }
        _ => {}
    }
}

/// `A` in `A.B.C`, which nests as a `member_expression` inside a `nested_identifier`.
fn leftmost_identifier(nested: Node) -> Option<Node> {
    let mut node = nested;
    while matches!(node.kind(), "nested_identifier" | "member_expression") {
        node = node.child_by_field_name("object")?;
    }
    (node.kind() == "identifier").then_some(node)
}

fn unquote(text: &str) -> &str {
    let quotes: &[char] = &['\'', '"', '`'];
    text.strip_prefix(quotes)
        .and_then(|inner| inner.strip_suffix(quotes))
        .unwrap_or(text)
}

/// `'./a/b'` → level 1, `["a", "b"]`; `'../a'` → level 2, `["a"]`; `'pkg/sub'` → level 0.
/// Bundler query and fragment suffixes (`'./data.txt?raw'`) are not part of the path.
fn specifier_path(specifier: &str) -> ImportPath {
    let path = specifier.split(['?', '#']).next().unwrap_or(specifier);
    let mut parts = path.split('/').peekable();
    let mut relative_level = 0;
    while let Some(&part) = parts.peek() {
        match part {
            "." => relative_level = relative_level.max(1),
            ".." => relative_level = relative_level.max(1) + 1,
            _ => break,
        }
        parts.next();
    }
    ImportPath {
        relative_level,
        ..ImportPath::absolute(
            parts
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// The module string of `import … from 'a'`, or of TypeScript's `import x = require('a')`.
fn import_source(statement: Node) -> Option<Node> {
    if let Some(source) = statement.child_by_field_name("source") {
        return Some(source);
    }
    let mut cursor = statement.walk();
    let require_clause = statement
        .named_children(&mut cursor)
        .find(|child| child.kind() == "import_require_clause");
    require_clause.and_then(|clause| clause.child_by_field_name("source"))
}

/// The string literal passed to `require(…)`, if `call` is such a call.
///
/// `require()` and `require(variable)` name no static module and yield nothing.
fn required_module<'tree>(call: Node<'tree>, source_code: &[u8]) -> Option<Node<'tree>> {
    let function = call.child_by_field_name("function")?;
    if function.kind() != "identifier" || node_text(function, source_code) != "require" {
        return None;
    }
    let arguments = call.child_by_field_name("arguments")?;
    if arguments.kind() != "arguments" {
        return None;
    }
    let mut cursor = arguments.walk();
    let first_argument = arguments
        .named_children(&mut cursor)
        .find(|argument| argument.kind() != "comment")?;
    (first_argument.kind() == "string").then_some(first_argument)
}

/// Complexity rules: functions, methods and arrow functions; `if`, loops,
/// `switch`, `catch`, ternaries, `&&`, `||`, `??`, labelled jumps.
pub(super) const COMPLEXITY: Rules = Rules {
    construct: complexity_construct,
    function_name,
    container_name: |node, source_code| match node.kind() {
        "class_declaration" | "class" | "abstract_class_declaration" | "interface_declaration" => {
            field_text(node, "name", source_code)
        }
        _ if complexity_construct(node, source_code) == Construct::Function => {
            function_name(node, source_code)
        }
        _ => None,
    },
    anonymous_name: "<anonymous>",
    separator: ".",
};

fn complexity_construct(node: Node, source_code: &[u8]) -> Construct {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "function_expression"
        | "generator_function"
        | "arrow_function"
        | "method_definition" => Construct::Function,
        "if_statement"
            if node
                .parent()
                .is_some_and(|parent| parent.kind() == "else_clause") =>
        {
            Construct::ElseIf
        }
        "if_statement" | "for_statement" | "for_in_statement" | "while_statement"
        | "do_statement" | "catch_clause" | "ternary_expression" => {
            Construct::Structure { decisions: 1 }
        }
        "else_clause" if has_child_of_kind(node, &["if_statement"]) => Construct::Ignore,
        "else_clause" => Construct::Else,
        // Every `case` is a decision; `default` is the remaining path.
        "switch_statement" => Construct::Structure {
            decisions: node
                .child_by_field_name("body")
                .map_or(0, |body| count_children(body, "switch_case")),
        },
        "binary_expression" => logical_operator(node, &["&&", "||", "??"], source_code),
        "break_statement" | "continue_statement" if node.child_by_field_name("label").is_some() => {
            Construct::LabelledJump
        }
        _ => Construct::Ignore,
    }
}

/// A function's own name, or for an anonymous one, the variable, property
/// or class field it is assigned to.
fn function_name(node: Node, source_code: &[u8]) -> Option<String> {
    if let Some(name) = field_text(node, "name", source_code) {
        return Some(name);
    }
    let parent = node.parent()?;
    match parent.kind() {
        "variable_declarator" => field_text(parent, "name", source_code),
        "pair" => field_text(parent, "key", source_code),
        "assignment_expression" => field_text(parent, "left", source_code),
        "field_definition" => field_text(parent, "property", source_code),
        "public_field_definition" => field_text(parent, "name", source_code),
        _ => None,
    }
}

/// TypeScript typing rules. A parameter without a type or default value is
/// implicitly `any`; a function with a body infers its return type, a
/// signature without one (interface method, overload, `declare`) does not.
/// Functions passed as arguments or assigned to a typed variable take their
/// types from the context, so only functions assigned to an untyped variable,
/// field or default export are counted, besides declarations and methods.
/// `any` is dynamic. Exported declarations, `declare`d ones and the
/// non-`private` members of exported classes and interfaces are public.
pub(super) const TYPING: TypingRules = TypingRules {
    signature,
    is_dynamic: |written, source_code| {
        contains_named(written, "predefined_type", "any", source_code)
    },
    is_public,
    escape_hatch,
};

fn signature<'tree>(node: Node<'tree>, source_code: &[u8]) -> Option<Vec<Slot<'tree>>> {
    let has_body = match node.kind() {
        "function_declaration" | "generator_function_declaration" => true,
        "method_definition" => node
            .parent()
            .is_some_and(|parent| parent.kind() == "class_body"),
        "function_signature" | "method_signature" | "abstract_method_signature" => false,
        "function_expression" | "generator_function" | "arrow_function" => {
            let parent = node.parent()?;
            match parent.kind() {
                "variable_declarator" | "public_field_definition" => {
                    parent.child_by_field_name("type").is_none()
                }
                "export_statement" => true,
                _ => false,
            }
        }
        _ => false,
    };
    let is_signature = has_body
        || matches!(
            node.kind(),
            "function_signature" | "method_signature" | "abstract_method_signature"
        );
    if !is_signature {
        return None;
    }
    let mut slots: Vec<Slot> = parameters(node)
        .into_iter()
        .filter(|parameter| {
            matches!(
                parameter.kind(),
                "required_parameter" | "optional_parameter"
            )
        })
        .map(|parameter| {
            let annotation = match parameter.child_by_field_name("type") {
                Some(written) => Annotation::Written(written),
                None if parameter.child_by_field_name("value").is_some() => Annotation::Inferred,
                None => Annotation::Missing,
            };
            let pattern = parameter
                .child_by_field_name("pattern")
                .unwrap_or(parameter);
            Slot::parameter(pattern, source_code, annotation)
        })
        .collect();
    // `x => …`: a single parameter without parentheses has no type.
    if let Some(parameter) = node.child_by_field_name("parameter") {
        slots.push(Slot::parameter(parameter, source_code, Annotation::Missing));
    }
    if field_text(node, "name", source_code).as_deref() != Some("constructor") {
        slots.push(Slot::return_type(
            match node.child_by_field_name("return_type") {
                Some(written) => Annotation::Written(written),
                None if has_body => Annotation::Inferred,
                None => Annotation::Missing,
            },
        ));
    }
    Some(slots)
}

fn is_public(function: Node, source_code: &[u8]) -> bool {
    let is_private_member = |node: Node| {
        node.child_by_field_name("name")
            .is_some_and(|name| name.kind() == "private_property_identifier")
            || {
                let mut cursor = node.walk();
                node.children(&mut cursor).any(|child| {
                    child.kind() == "accessibility_modifier"
                        && node_text(child, source_code) == "private"
                })
            }
    };
    if is_private_member(function) {
        return false;
    }
    let mut statement = function;
    while let Some(parent) = statement.parent() {
        if parent.kind() == "program" {
            break;
        }
        let allowed = match parent.kind() {
            "class_body"
            | "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "interface_body"
            | "interface_declaration"
            | "object_type"
            | "type_alias_declaration"
            | "export_statement"
            | "ambient_declaration"
            | "variable_declarator"
            | "lexical_declaration"
            | "variable_declaration" => true,
            "public_field_definition" => !is_private_member(parent),
            _ => false,
        };
        if !allowed {
            return false;
        }
        statement = parent;
    }
    match statement.kind() {
        "export_statement" | "ambient_declaration" => true,
        _ => {
            let name = match statement.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    let mut declarator = function;
                    while declarator.kind() != "variable_declarator" {
                        match declarator.parent() {
                            Some(parent) => declarator = parent,
                            None => return false,
                        }
                    }
                    field_text(declarator, "name", source_code)
                }
                _ => field_text(statement, "name", source_code),
            };
            name.is_some_and(|name| {
                statement
                    .parent()
                    .is_some_and(|program| exported_names(program, source_code).contains(&name))
            })
        }
    }
}

/// Names exported by `export { a, b as c }` and `export default a`.
fn exported_names(program: Node, source_code: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut cursor = program.walk();
    for statement in program.named_children(&mut cursor) {
        if statement.kind() != "export_statement"
            || statement.child_by_field_name("source").is_some()
        {
            continue;
        }
        if let Some(value) = statement
            .child_by_field_name("value")
            .filter(|value| value.kind() == "identifier")
        {
            names.push(node_text(value, source_code));
        }
        let mut cursor = statement.walk();
        for clause in statement
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "export_clause")
        {
            names.extend(
                specifiers(clause, "export_specifier", source_code)
                    .into_iter()
                    .filter_map(|name| name.item),
            );
        }
    }
    names
}

/// `as any`, `<any>value`, and `@ts-ignore`, `@ts-expect-error`, `@ts-nocheck` comments.
fn escape_hatch(node: Node, source_code: &[u8]) -> Option<&'static str> {
    match node.kind() {
        // `value as any`: the type follows the expression; `<any>value`: it is
        // the only argument of the leading `type_arguments`.
        "as_expression" | "type_assertion" => {
            let written = match node.kind() {
                "as_expression" => node.named_child(1),
                _ => node
                    .named_child(0)
                    .and_then(|arguments| arguments.named_child(0)),
            }?;
            (written.kind() == "predefined_type" && node_text(written, source_code) == "any")
                .then_some("as any")
        }
        "comment" => {
            let text = node_text(node, source_code);
            ["ts-ignore", "ts-expect-error", "ts-nocheck"]
                .into_iter()
                .find(|directive| text.contains(&format!("@{directive}")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::specifier_path;
    use crate::analysis::{ImportPath, Language};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;

    fn imports(language: Language, source_code: &str) -> Vec<(String, DependencyKind)> {
        analyze_file(language, source_code.as_bytes(), "src/a.js")
            .imports
            .into_iter()
            .map(|import| (import.text, import.kind))
            .collect()
    }

    fn owned(text: &str, kind: DependencyKind) -> (String, DependencyKind) {
        (text.to_owned(), kind)
    }

    #[test]
    fn imports_and_top_level_requires() {
        assert_eq!(
            imports(
                Language::JavaScript,
                "const y = require('y');\nimport z from './z';"
            ),
            [
                owned("y", DependencyKind::Require),
                owned("./z", DependencyKind::Import)
            ]
        );
    }

    #[test]
    fn requires_nested_inside_other_calls_are_found() {
        let source_code =
            "foo(require('x'));\ndescribe('suite', () => { const b = require(\"b\"); });";
        assert_eq!(
            imports(Language::JavaScript, source_code),
            [
                owned("x", DependencyKind::Require),
                owned("b", DependencyKind::Require)
            ]
        );
    }

    #[test]
    fn requires_without_a_string_argument_are_ignored() {
        assert!(
            imports(
                Language::JavaScript,
                "require();\nrequire(name);\nrequire(/* c */);"
            )
            .is_empty()
        );
    }

    #[test]
    fn typescript_shares_the_javascript_rules() {
        let source_code =
            "import type { A } from './a';\nimport b = require('./b');\nlet c: C = require('c');";
        assert_eq!(
            imports(Language::TypeScript, source_code),
            [
                owned("./a", DependencyKind::Import),
                owned("./b", DependencyKind::Import),
                owned("c", DependencyKind::Require)
            ]
        );
    }

    #[test]
    fn jsx_parses_as_javascript() {
        let source_code = "import { Card } from './Card';\n\nexport function List({ items }) {\n  return <ul>{items.map((item) => item.done ? <Card {...item} /> : null)}</ul>;\n}\n";
        let analysis = analyze_file(Language::JavaScript, source_code.as_bytes(), "src/List.jsx");
        assert_eq!(
            imports(Language::JavaScript, source_code),
            [owned("./Card", DependencyKind::Import)]
        );
        assert_eq!(analysis.declarations, ["List"]);
        let functions: Vec<(&str, usize)> = analysis
            .functions
            .iter()
            .map(|function| (function.name.as_str(), function.cyclomatic_complexity))
            .collect();
        assert_eq!(functions, [("List", 1), ("List.<anonymous>", 2)]);
    }

    #[test]
    fn tsx_parses_elements_and_generics() {
        let source_code = "import type { Props } from './types';\n\nexport const Row = <T,>({ value }: Props<T>) => <td>{value as any}</td>;\n\nexport function Table(props) {\n  return <table>{props.rows.length > 0 && <Row value={1} />}</table>;\n}\n";
        let analysis = analyze_file(Language::Tsx, source_code.as_bytes(), "src/Table.tsx");
        assert_eq!(
            imports(Language::Tsx, source_code),
            [owned("./types", DependencyKind::Import)]
        );
        assert_eq!(analysis.declarations, ["Row", "Table"]);
        let functions: Vec<(&str, usize)> = analysis
            .functions
            .iter()
            .map(|function| (function.name.as_str(), function.cyclomatic_complexity))
            .collect();
        assert_eq!(functions, [("Row", 1), ("Table", 2)]);
        let typing = analysis.typing.expect("TSX is typed");
        let weak: Vec<(&str, Option<&str>)> = typing
            .weak_slots
            .iter()
            .map(|slot| (slot.function.as_str(), slot.parameter.as_deref()))
            .collect();
        assert_eq!(weak, [("Table", Some("props"))]);
        let escape_hatches: Vec<&str> = typing
            .escape_hatches
            .iter()
            .map(|escape_hatch| escape_hatch.kind.as_str())
            .collect();
        assert_eq!(escape_hatches, ["as any"]);
    }

    #[test]
    fn names_re_exports_and_declarations() {
        let source_code = "import D, { A, B as C } from './x';\nimport * as ns from './y';\nimport './side';\nexport { E, F as G } from './e';\nexport * from './all';\nexport * as group from './group';\nexport function f() {}\nexport const h = 1, k = 2;\nexport default class {}\nconst local = 3;\nexport { local as renamed };\ninterface I {}";
        let analysis = analyze_file(Language::TypeScript, source_code.as_bytes(), "src/index.ts");
        // (statement text, kind, item, alias, wildcard) for every path.
        type PathSummary<'a> = (
            &'a str,
            DependencyKind,
            Option<&'a str>,
            Option<&'a str>,
            bool,
        );
        let paths: Vec<PathSummary> = analysis
            .imports
            .iter()
            .flat_map(|import| {
                import.paths.iter().map(move |path| {
                    (
                        import.text.as_str(),
                        import.kind,
                        path.item.as_deref(),
                        path.alias.as_deref(),
                        path.wildcard,
                    )
                })
            })
            .collect();
        assert_eq!(
            paths,
            [
                (
                    "./x",
                    DependencyKind::Import,
                    Some("default"),
                    Some("D"),
                    false
                ),
                ("./x", DependencyKind::Import, Some("A"), None, false),
                ("./x", DependencyKind::Import, Some("B"), Some("C"), false),
                ("./y", DependencyKind::Import, None, Some("ns"), false),
                ("./side", DependencyKind::Import, None, None, false),
                ("./e", DependencyKind::ReExport, Some("E"), None, false),
                ("./e", DependencyKind::ReExport, Some("F"), Some("G"), false),
                ("./all", DependencyKind::ReExport, None, None, true),
                (
                    "./group",
                    DependencyKind::ReExport,
                    None,
                    Some("group"),
                    false
                ),
            ]
        );
        assert_eq!(
            analysis.declarations,
            ["f", "h", "k", "default", "local", "renamed", "I"]
        );
    }

    #[test]
    fn namespaces_and_ambient_declarations_are_declared() {
        let source_code = "namespace A { }\nexport namespace B { }\ndeclare namespace C { }\nexport declare namespace D.E.F { }\nmodule G { }\ndeclare module 'augmented' { }\ndeclare global { }\ndeclare function h(): void;\nexport declare const i: number;\nexport declare class J { }\nfunction overloaded(a: string): void;\nfunction overloaded(a: unknown) {}\nnamespace A { }";
        let analysis = analyze_file(
            Language::TypeScript,
            source_code.as_bytes(),
            "src/types.d.ts",
        );
        assert_eq!(
            analysis.declarations,
            [
                "A",
                "B",
                "C",
                "D",
                "G",
                "h",
                "i",
                "J",
                "overloaded",
                "overloaded",
                "A"
            ]
        );
    }

    #[test]
    fn specifiers_become_relative_paths() {
        let path = |level: usize, segments: &[&str]| ImportPath {
            relative_level: level,
            ..ImportPath::absolute(
                segments
                    .iter()
                    .map(|segment| (*segment).to_owned())
                    .collect(),
            )
        };
        assert_eq!(specifier_path("./a/b"), path(1, &["a", "b"]));
        assert_eq!(specifier_path("../../a"), path(3, &["a"]));
        assert_eq!(specifier_path("."), path(1, &[]));
        assert_eq!(
            specifier_path("@scope/pkg/sub"),
            path(0, &["@scope", "pkg", "sub"])
        );
        assert_eq!(
            specifier_path("../data/game.pgn?raw"),
            path(2, &["data", "game.pgn"])
        );
        assert_eq!(specifier_path("./icon.svg#symbol"), path(1, &["icon.svg"]));
    }
}
