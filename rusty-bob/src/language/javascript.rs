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
            } else if let Some(argument) = dynamically_imported_module(node) {
                let (kind, names) = match type_member(node, source_code) {
                    Some(names) => (DependencyKind::Import, names),
                    None => (
                        DependencyKind::DynamicImport,
                        dynamic_import_bindings(node, source_code),
                    ),
                };
                analysis
                    .imports
                    .push(module_import(argument, source_code, kind, names));
            }
            // Calls nest: `wrap(require('a'))`, `describe(() => require('b'))`.
            Visit::Descend
        }
        _ => Visit::Descend,
    });
    re_export_imported_bindings(root, source_code, analysis);
    if is_configuration_file(&analysis.path) {
        configured_files(root, source_code, analysis);
    }
}

/// `vite.config.ts`, `vitest.config.mts`, `.eslintrc.cjs`: files a tool loads.
fn is_configuration_file(path: &str) -> bool {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    file_name.contains(".config.") || (file_name.starts_with('.') && file_name.contains("rc."))
}

/// Configuration names the files a tool loads as strings: `input:
/// './server/app.ts'`, `setupFiles: ['./test/setup.ts']`. Each relative path
/// written in full (no glob, no interpolation) becomes a reference.
fn configured_files(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut references = Vec::new();
    visit_descendants(root, |node| {
        let literal = match node.kind() {
            "string" => true,
            "template_string" => {
                let mut cursor = node.walk();
                !node
                    .named_children(&mut cursor)
                    .any(|child| child.kind() == "template_substitution")
            }
            _ => return Visit::Descend,
        };
        let text = node_text(node, source_code);
        let written = unquote(&text);
        let path = specifier_path(written);
        let names_a_file = literal
            && (written.starts_with("./") || written.starts_with("../"))
            && !written.contains(['*', '{', '[', ' '])
            && !path.segments.is_empty();
        let seen = analysis
            .imports
            .iter()
            .chain(&references)
            .any(|import| import.text == written);
        if names_a_file && !seen {
            references.push(module_import(
                node,
                source_code,
                DependencyKind::Reference,
                vec![Name::whole_module()],
            ));
        }
        Visit::Skip
    });
    analysis.imports.extend(references);
}

/// `import Root from './card.svelte'; export { Root as Card }` passes the
/// import on, like `export { default as Card } from './card.svelte'`: the
/// exported name becomes a re-export of the imported one instead of a
/// declaration, so it is followed to the file that defines it.
fn re_export_imported_bindings(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut re_exports = Vec::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor).filter(|statement| {
        statement.kind() == "export_statement" && statement.child_by_field_name("source").is_none()
    }) {
        let mut cursor = statement.walk();
        for clause in statement
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "export_clause")
        {
            for name in specifiers(clause, "export_specifier", source_code) {
                let Some(local) = name.item else {
                    continue;
                };
                let exported = name.alias.unwrap_or_else(|| local.clone());
                let imported = analysis
                    .imports
                    .iter()
                    .filter(|import| import.kind == DependencyKind::Import)
                    .find_map(|import| {
                        let path = import
                            .paths
                            .iter()
                            .find(|path| path.local_name() == Some(local.as_str()))?;
                        Some((import.text.clone(), path.clone()))
                    });
                let Some((text, path)) = imported else {
                    continue;
                };
                if let Some(position) = analysis
                    .declarations
                    .iter()
                    .position(|declaration| *declaration == exported)
                {
                    analysis.declarations.remove(position);
                }
                let alias = (path.item.as_deref() != Some(exported.as_str())).then_some(exported);
                re_exports.push(Import {
                    text,
                    kind: DependencyKind::ReExport,
                    paths: vec![ImportPath { alias, ..path }],
                });
            }
        }
    }
    analysis.imports.extend(re_exports);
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
                if let Some(pattern) = declarator.child_by_field_name("name") {
                    declarations.extend(bound_identifiers(pattern, source_code));
                }
            }
        }
        _ => {}
    }
}

/// The names a binding pattern introduces: `a`, `{ a, b: c, ...rest }` →
/// `a`, `c`, `rest`; `[x, y = 1]` → `x`, `y`; a TypeScript parameter's pattern.
pub(super) fn bound_identifiers(pattern: Node, source_code: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut pending = vec![pattern];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                names.push(node_text(node, source_code));
            }
            "pair_pattern" => pending.extend(node.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => {
                pending.extend(node.child_by_field_name("left"));
            }
            "required_parameter" | "optional_parameter" => {
                pending.extend(node.child_by_field_name("pattern"));
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).collect();
                pending.extend(children.into_iter().rev());
            }
            _ => {}
        }
    }
    names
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

/// The module string of `import('a')` (or of a template literal without
/// substitutions); `import(variable)` names no static module.
fn dynamically_imported_module(call: Node) -> Option<Node> {
    let function = call.child_by_field_name("function")?;
    if function.kind() != "import" {
        return None;
    }
    let arguments = call.child_by_field_name("arguments")?;
    let mut cursor = arguments.walk();
    let first_argument = arguments
        .named_children(&mut cursor)
        .find(|argument| argument.kind() != "comment")?;
    let is_static = match first_argument.kind() {
        "string" => true,
        "template_string" => !has_child_of_kind(first_argument, &["template_substitution"]),
        _ => false,
    };
    is_static.then_some(first_argument)
}

/// Kinds a TypeScript `import('a')` written as a type sits under.
const TYPE_CONTEXTS: [&str; 7] = [
    "type_annotation",
    "type_query",
    "type_alias_declaration",
    "type_arguments",
    "interface_body",
    "extends_type_clause",
    "implements_clause",
];

/// For TypeScript's `import('a')` in a type (`typeof import('a')`,
/// `import('a').Name`), the name it takes, as from `import type`: a type
/// dependency, not a module loaded on demand. `None` outside types.
fn type_member(call: Node, source_code: &[u8]) -> Option<Vec<Name>> {
    let mut node = call;
    let in_type = loop {
        let Some(parent) = node.parent() else {
            break false;
        };
        if TYPE_CONTEXTS.contains(&parent.kind()) {
            break true;
        }
        // `value as import('a').T`: only the part after `as` is a type.
        if matches!(parent.kind(), "as_expression" | "satisfies_expression") {
            break parent
                .named_child(1)
                .is_some_and(|written| written.id() == node.id());
        }
        if parent.kind().ends_with("statement") || parent.kind() == "program" {
            break false;
        }
        node = parent;
    };
    if !in_type {
        return None;
    }
    let member = call
        .parent()
        .filter(|parent| parent.kind() == "member_expression")
        .and_then(|member| member.child_by_field_name("property"))
        .map(|property| node_text(property, source_code));
    Some(vec![Name {
        item: member,
        ..Name::whole_module()
    }])
}

/// What an `import('a')` binds, so the names it brings in resolve like those
/// of a static import:
/// `const { A, default: B } = await import('a')` → `A`, `default` (as `B`);
/// `const m = await import('a')` → the module as `m`;
/// `const Page = lazy(() => import('a'))` → `default` as `Page` (React's
/// `lazy`, Vue's `defineAsyncComponent` and the like take the default export).
/// Anything else takes the module as a whole.
fn dynamic_import_bindings(call: Node, source_code: &[u8]) -> Vec<Name> {
    let mut node = call;
    while let Some(parent) = node.parent().filter(|parent| {
        matches!(
            parent.kind(),
            "await_expression" | "parenthesized_expression"
        )
    }) {
        node = parent;
    }
    if let Some(pattern) = declared_name(node) {
        return match pattern.kind() {
            "identifier" => vec![Name {
                alias: Some(node_text(pattern, source_code)),
                ..Name::whole_module()
            }],
            "object_pattern" => destructured_names(pattern, source_code),
            _ => vec![Name::whole_module()],
        };
    }
    // `wrapper(() => import('a'))` as the value of a declaration.
    let lazy_binding = node
        .parent()
        .filter(|arrow| {
            arrow.kind() == "arrow_function"
                && arrow
                    .child_by_field_name("body")
                    .is_some_and(|body| body.id() == node.id())
        })
        .and_then(|arrow| arrow.parent())
        .filter(|arguments| arguments.kind() == "arguments")
        .and_then(|arguments| arguments.parent())
        .filter(|wrapper| wrapper.kind() == "call_expression")
        .and_then(declared_name)
        .filter(|name| name.kind() == "identifier");
    match lazy_binding {
        Some(name) => vec![Name {
            item: Some("default".to_owned()),
            alias: Some(node_text(name, source_code)),
            wildcard: false,
        }],
        None => vec![Name::whole_module()],
    }
}

/// The name (or pattern) `value` is assigned to, when it is the value of a variable declarator.
fn declared_name(value: Node) -> Option<Node> {
    value
        .parent()
        .filter(|declarator| {
            declarator.kind() == "variable_declarator"
                && declarator
                    .child_by_field_name("value")
                    .is_some_and(|written| written.id() == value.id())
        })
        .and_then(|declarator| declarator.child_by_field_name("name"))
}

/// `{ A, default: B, c: { d } }` → `A`, `default` (as `B`), `c`.
fn destructured_names(pattern: Node, source_code: &[u8]) -> Vec<Name> {
    let mut names = Vec::new();
    let mut cursor = pattern.walk();
    for property in pattern.named_children(&mut cursor) {
        match property.kind() {
            "shorthand_property_identifier_pattern" => names.push(Name {
                item: Some(node_text(property, source_code)),
                ..Name::whole_module()
            }),
            "pair_pattern" => {
                let Some(key) = property.child_by_field_name("key") else {
                    continue;
                };
                let item = unquote(&node_text(key, source_code)).to_owned();
                let alias = property
                    .child_by_field_name("value")
                    .filter(|value| value.kind() == "identifier")
                    .map(|value| node_text(value, source_code))
                    .filter(|alias| *alias != item);
                names.push(Name {
                    item: Some(item),
                    alias,
                    wildcard: false,
                });
            }
            _ => {}
        }
    }
    if names.is_empty() {
        names.push(Name::whole_module());
    }
    names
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
    fn configuration_files_reference_the_files_they_name() {
        let references = |path: &str, source_code: &str| -> Vec<(String, DependencyKind)> {
            analyze_file(Language::TypeScript, source_code.as_bytes(), path)
                .imports
                .into_iter()
                .map(|import| (import.text, import.kind))
                .collect()
        };
        let source_code = "import { defineConfig } from 'vite';\nimport shared from './shared.config';\nexport default defineConfig({\n  root: './',\n  build: { input: './server/app.ts', outDir: `../dist` },\n  test: { setupFiles: ['./test/setup.ts', './server/app.ts'], include: ['./src/**/*.test.ts'] },\n  alias: { pages: `./src/${name}` },\n  plugins: [shared, 'name with ./ inside'],\n});";
        assert_eq!(
            references("web/vite.config.ts", source_code),
            [
                owned("vite", DependencyKind::Import),
                owned("./shared.config", DependencyKind::Import),
                owned("./server/app.ts", DependencyKind::Reference),
                owned("../dist", DependencyKind::Reference),
                owned("./test/setup.ts", DependencyKind::Reference),
            ]
        );
        assert_eq!(
            references(
                ".eslintrc.cjs",
                "module.exports = { extends: ['./base.js'] };"
            ),
            [owned("./base.js", DependencyKind::Reference)]
        );
        // Elsewhere, a string is only a string.
        assert!(references("src/routes.ts", source_code).len() == 2);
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

    /// `(text, kind, item, alias)` of every import path.
    fn import_paths(
        language: Language,
        source_code: &str,
    ) -> Vec<(String, DependencyKind, Option<String>, Option<String>)> {
        analyze_file(language, source_code.as_bytes(), "src/a.ts")
            .imports
            .into_iter()
            .flat_map(|import| {
                import
                    .paths
                    .into_iter()
                    .map(move |path| (import.text.clone(), import.kind, path.item, path.alias))
            })
            .collect()
    }

    fn path(
        text: &str,
        kind: DependencyKind,
        item: Option<&str>,
        alias: Option<&str>,
    ) -> (String, DependencyKind, Option<String>, Option<String>) {
        (
            text.to_owned(),
            kind,
            item.map(str::to_owned),
            alias.map(str::to_owned),
        )
    }

    #[test]
    fn exporting_an_imported_binding_re_exports_it() {
        let source_code = "import Root from './card.svelte';\nimport { Title as Heading, helper } from './parts';\nimport * as icons from './icons';\nexport { Root, Root as Card, Heading, icons, local };";
        let analysis = analyze_file(
            Language::TypeScript,
            source_code.as_bytes(),
            "src/card/index.ts",
        );
        assert_eq!(analysis.declarations, ["local"]);
        let re_exports: Vec<(&str, Option<&str>, Option<&str>)> = analysis
            .imports
            .iter()
            .filter(|import| import.kind == DependencyKind::ReExport)
            .flat_map(|import| {
                import.paths.iter().map(move |path| {
                    (
                        import.text.as_str(),
                        path.item.as_deref(),
                        path.alias.as_deref(),
                    )
                })
            })
            .collect();
        assert_eq!(
            re_exports,
            [
                ("./card.svelte", Some("default"), Some("Root")),
                ("./card.svelte", Some("default"), Some("Card")),
                ("./parts", Some("Title"), Some("Heading")),
                ("./icons", None, Some("icons")),
            ]
        );
    }

    #[test]
    fn dynamic_imports_and_what_they_bind() {
        let source_code = "import('./plain');\nimport(`./template`);\nimport(`./locale/${language}`);\nimport(name);\nconst { A, default: B, 'c': C, D: D } = await import('./destructured');\nconst module = await import('./namespace');\nconst Page = lazy(() => import('./lazy'));\nconst Settings = React.lazy(() => import(/* chunk */ './settings'));\nexport function load() { return import('./returned'); }\nconst [first] = await import('./array');";
        assert_eq!(
            import_paths(Language::TypeScript, source_code),
            [
                path("./plain", DependencyKind::DynamicImport, None, None),
                path("./template", DependencyKind::DynamicImport, None, None),
                path(
                    "./destructured",
                    DependencyKind::DynamicImport,
                    Some("A"),
                    None
                ),
                path(
                    "./destructured",
                    DependencyKind::DynamicImport,
                    Some("default"),
                    Some("B")
                ),
                path(
                    "./destructured",
                    DependencyKind::DynamicImport,
                    Some("c"),
                    Some("C")
                ),
                path(
                    "./destructured",
                    DependencyKind::DynamicImport,
                    Some("D"),
                    None
                ),
                path(
                    "./namespace",
                    DependencyKind::DynamicImport,
                    None,
                    Some("module")
                ),
                path(
                    "./lazy",
                    DependencyKind::DynamicImport,
                    Some("default"),
                    Some("Page")
                ),
                path(
                    "./settings",
                    DependencyKind::DynamicImport,
                    Some("default"),
                    Some("Settings")
                ),
                path("./returned", DependencyKind::DynamicImport, None, None),
                path("./array", DependencyKind::DynamicImport, None, None),
            ]
        );
    }

    #[test]
    fn imports_written_as_types_are_type_dependencies() {
        let source_code = "type Snippet = import('svelte').Snippet;\nlet x: typeof import('./config');\ninterface Props { children?: import('svelte').Snippet<[number]> }\nconst y = value as import('./types').Shape;\nconst z = (await import('./runtime')) as Thing;\nfunction f(a: Array<import('./item').Item>) {}";
        assert_eq!(
            import_paths(Language::TypeScript, source_code),
            [
                path("svelte", DependencyKind::Import, Some("Snippet"), None),
                path("./config", DependencyKind::Import, None, None),
                path("svelte", DependencyKind::Import, Some("Snippet"), None),
                path("./types", DependencyKind::Import, Some("Shape"), None),
                path("./runtime", DependencyKind::DynamicImport, None, None),
                path("./item", DependencyKind::Import, Some("Item"), None),
            ]
        );
    }

    #[test]
    fn dynamic_imports_in_svelte_scripts() {
        let analysis = analyze_file(
            Language::Svelte,
            b"<script lang=\"ts\">\n  const Chart = lazy(() => import('./Chart.svelte'));\n  const { format } = await import('$lib/format');\n</script>\n",
            "src/Page.svelte",
        );
        let paths: Vec<(String, Option<String>, Option<String>)> = analysis
            .imports
            .iter()
            .flat_map(|import| {
                import
                    .paths
                    .iter()
                    .map(move |path| (import.text.clone(), path.item.clone(), path.alias.clone()))
            })
            .collect();
        assert_eq!(
            paths,
            [
                (
                    "./Chart.svelte".to_owned(),
                    Some("default".to_owned()),
                    Some("Chart".to_owned())
                ),
                ("$lib/format".to_owned(), Some("format".to_owned()), None),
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
