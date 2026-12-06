//! React-style components in JavaScript and TypeScript: the components a
//! file renders (`<Card />`) and those it defines (capitalized functions,
//! classes and constants returning JSX).

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::javascript::bound_identifiers;
use super::markup::{file_stem, is_component_name};
use super::{Visit, node_text, visit_descendants};
use crate::analysis::{ComponentDefinition, ComponentUsage, FileAnalysis};

pub(super) fn analyze(root: Node, source_code: &[u8], analysis: &mut FileAnalysis) {
    analysis
        .component_usages
        .extend(component_usages(root, source_code));
    analysis
        .components
        .extend(component_definitions(root, source_code, &analysis.path));
}

const JSX_ELEMENTS: [&str; 3] = ["jsx_element", "jsx_self_closing_element", "jsx_fragment"];

const FUNCTIONS: [&str; 6] = [
    "function_declaration",
    "generator_function_declaration",
    "function_expression",
    "generator_function",
    "arrow_function",
    "method_definition",
];

/// Every JSX element naming a component, attribute values included
/// (`element={<Page />}`); intrinsic elements (`<div>`) and namespaced ones
/// (`<svg:rect>`) are left out.
fn component_usages(root: Node, source_code: &[u8]) -> Vec<ComponentUsage> {
    let mut bindings: HashMap<usize, HashSet<String>> = HashMap::new();
    let mut usages = Vec::new();
    visit_descendants(root, |node| {
        if matches!(
            node.kind(),
            "jsx_opening_element" | "jsx_self_closing_element"
        ) && let Some(name) = node.child_by_field_name("name")
            && matches!(name.kind(), "identifier" | "member_expression")
        {
            let written: String = node_text(name, source_code)
                .chars()
                .filter(|character| !character.is_whitespace())
                .collect();
            if is_component_name(&written) {
                let first = written.split('.').next().unwrap_or_default();
                let mut ancestor = node.parent();
                let mut bound_locally = false;
                while let Some(function) = ancestor {
                    if FUNCTIONS.contains(&function.kind())
                        && bindings
                            .entry(function.id())
                            .or_insert_with(|| local_bindings(function, source_code))
                            .contains(first)
                    {
                        bound_locally = true;
                        break;
                    }
                    ancestor = function.parent();
                }
                usages.push(ComponentUsage {
                    name: written,
                    line: node.start_position().row + 1,
                    bound_locally,
                });
            }
        }
        Visit::Descend
    });
    usages
}

/// Names a function binds: its parameters and the variables declared in its body.
fn local_bindings(function: Node, source_code: &[u8]) -> HashSet<String> {
    let mut names = HashSet::new();
    if let Some(parameter) = function.child_by_field_name("parameter") {
        names.extend(bound_identifiers(parameter, source_code));
    }
    if let Some(parameters) = function.child_by_field_name("parameters") {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            names.extend(bound_identifiers(parameter, source_code));
        }
    }
    if let Some(body) = function.child_by_field_name("body") {
        visit_descendants(body, |node| match node.kind() {
            "variable_declarator" => {
                if let Some(pattern) = node.child_by_field_name("name") {
                    names.extend(bound_identifiers(pattern, source_code));
                }
                Visit::Descend
            }
            "for_in_statement" => {
                if let Some(pattern) = node.child_by_field_name("left") {
                    names.extend(bound_identifiers(pattern, source_code));
                }
                Visit::Descend
            }
            "catch_clause" => {
                if let Some(pattern) = node.child_by_field_name("parameter") {
                    names.extend(bound_identifiers(pattern, source_code));
                }
                Visit::Descend
            }
            _ => Visit::Descend,
        });
    }
    names
}

/// Top-level components: capitalized functions, classes and constants whose
/// code contains JSX, with the other names they go by. `export default
/// Name`, `export default memo(Name)` and `export { Name as Alias }` add to
/// the names of `Name`, and so does a capitalized constant wrapping it
/// (`export const Memo = memo(Name, equal)`); an anonymous default export
/// containing JSX is a component named after the file.
fn component_definitions(root: Node, source_code: &[u8], path: &str) -> Vec<ComponentDefinition> {
    let mut definitions: Vec<ComponentDefinition> = Vec::new();
    // Names a component declared elsewhere in the file goes by: (local name, other name).
    let mut exported_later: Vec<(String, String)> = Vec::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        let declaration = match statement.kind() {
            "export_statement" => statement.child_by_field_name("declaration"),
            _ => Some(statement),
        };
        if let Some(declaration) = declaration {
            exported_later.extend(wrapping_constants(declaration, source_code));
        }
        if statement.kind() != "export_statement" {
            definitions.extend(declared_components(statement, source_code, false));
            continue;
        }
        if statement.child_by_field_name("source").is_some() {
            continue;
        }
        let is_default = has_token(statement, "default");
        if let Some(declaration) = statement.child_by_field_name("declaration") {
            let mut declared = declared_components(declaration, source_code, !is_default);
            if is_default {
                for definition in &mut declared {
                    definition.exports.push("default".to_owned());
                }
            }
            definitions.extend(declared);
        }
        if let Some(value) = statement.child_by_field_name("value") {
            match wrapped_identifier(value, source_code) {
                Some(name) => exported_later.push((name, "default".to_owned())),
                None if contains_jsx(value) => definitions.push(ComponentDefinition {
                    name: file_stem(path).to_owned(),
                    line: statement.start_position().row + 1,
                    exports: vec!["default".to_owned()],
                }),
                None => {}
            }
        }
        let mut cursor = statement.walk();
        for clause in statement
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "export_clause")
        {
            let mut cursor = clause.walk();
            for specifier in clause
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "export_specifier")
            {
                let Some(name) = specifier.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name, source_code);
                let exported = specifier
                    .child_by_field_name("alias")
                    .map_or_else(|| name.clone(), |alias| node_text(alias, source_code));
                exported_later.push((name, exported));
            }
        }
    }
    // A wrapper's own names go to the component it wraps: `const Memo =
    // memo(Card); export default Memo`. Each step names an earlier one.
    let mut resolved: Vec<(String, String)> = Vec::new();
    for (name, other) in exported_later {
        let wrapped = resolved
            .iter()
            .rev()
            .find(|(_, earlier)| *earlier == name)
            .filter(|_| !definitions.iter().any(|definition| definition.name == name))
            .map_or(name, |(wrapped, _)| wrapped.clone());
        resolved.push((wrapped, other));
    }
    for (name, other) in resolved {
        if let Some(definition) = definitions
            .iter_mut()
            .find(|definition| definition.name == name)
            && !definition.exports.contains(&other)
        {
            definition.exports.push(other);
        }
    }
    definitions
}

/// `const Memo = memo(Card, equal)`: (wrapped name, wrapper name) for each
/// capitalized constant whose value only wraps another name.
fn wrapping_constants(statement: Node, source_code: &[u8]) -> Vec<(String, String)> {
    if !matches!(
        statement.kind(),
        "lexical_declaration" | "variable_declaration"
    ) {
        return Vec::new();
    }
    let mut cursor = statement.walk();
    statement
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "variable_declarator")
        .filter_map(|declarator| {
            let name = node_text(declarator.child_by_field_name("name")?, source_code);
            let value = declarator.child_by_field_name("value")?;
            if !is_component_name(&name) || name.contains('.') || contains_jsx(value) {
                return None;
            }
            let wrapped = wrapped_identifier(value, source_code)?;
            (wrapped != name).then_some((wrapped, name))
        })
        .collect()
}

/// The components a declaration statement defines; `exported` when the
/// statement is exported under its own names.
fn declared_components(
    statement: Node,
    source_code: &[u8],
    exported: bool,
) -> Vec<ComponentDefinition> {
    let definition = |name: Node, code: Node| {
        let name = node_text(name, source_code);
        (is_component_name(&name) && !name.contains('.') && contains_jsx(code)).then(|| {
            ComponentDefinition {
                exports: if exported {
                    vec![name.clone()]
                } else {
                    Vec::new()
                },
                name,
                line: statement.start_position().row + 1,
            }
        })
    };
    match statement.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "class_declaration"
        | "abstract_class_declaration" => statement
            .child_by_field_name("name")
            .and_then(|name| definition(name, statement))
            .into_iter()
            .collect(),
        "lexical_declaration" | "variable_declaration" => {
            let mut cursor = statement.walk();
            statement
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "variable_declarator")
                .filter_map(|declarator| {
                    let name = declarator
                        .child_by_field_name("name")
                        .filter(|name| name.kind() == "identifier")?;
                    let value = declarator
                        .child_by_field_name("value")
                        .filter(|value| is_component_value(*value))?;
                    definition(name, value)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// A value that can be a component: a function, a class, or a call making
/// one (`memo(…)`, `forwardRef(…)`, `styled.div(…)`); not an element or an
/// object holding elements (`const ICONS = { close: <X /> }`).
fn is_component_value(value: Node) -> bool {
    match value.kind() {
        "arrow_function" | "function_expression" | "function" | "class" | "call_expression" => true,
        "parenthesized_expression" | "as_expression" | "satisfies_expression" => {
            value.named_child(0).is_some_and(is_component_value)
        }
        _ => false,
    }
}

/// `Name`, `memo(Name, equal)`, `connect(state)(Name)`, `forwardRef(Name)`:
/// the identifier a value wraps, as the first argument of calls.
fn wrapped_identifier(value: Node, source_code: &[u8]) -> Option<String> {
    match value.kind() {
        "identifier" => Some(node_text(value, source_code)),
        "call_expression" => {
            let arguments = value.child_by_field_name("arguments")?;
            wrapped_identifier(arguments.named_child(0)?, source_code)
        }
        "parenthesized_expression" => wrapped_identifier(value.named_child(0)?, source_code),
        _ => None,
    }
}

fn has_token(node: Node, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| child.kind() == token)
}

fn contains_jsx(node: Node) -> bool {
    if JSX_ELEMENTS.contains(&node.kind()) {
        return true;
    }
    let mut found = false;
    visit_descendants(node, |descendant| {
        if found {
            return Visit::Skip;
        }
        found = JSX_ELEMENTS.contains(&descendant.kind());
        if found { Visit::Skip } else { Visit::Descend }
    });
    found
}

#[cfg(test)]
mod tests {
    use crate::analysis::{ComponentDefinition, Language};
    use crate::language::analyze_file;

    /// `(name, line, bound_locally)` of every usage.
    fn usages(language: Language, source_code: &str) -> Vec<(String, usize, bool)> {
        analyze_file(language, source_code.as_bytes(), "src/App.tsx")
            .component_usages
            .into_iter()
            .map(|usage| (usage.name, usage.line, usage.bound_locally))
            .collect()
    }

    fn usage(name: &str, line: usize, bound_locally: bool) -> (String, usize, bool) {
        (name.to_owned(), line, bound_locally)
    }

    fn definitions(path: &str, source_code: &str) -> Vec<ComponentDefinition> {
        let language =
            crate::analysis::Language::from_path(std::path::Path::new(path)).expect("supported");
        analyze_file(language, source_code.as_bytes(), path).components
    }

    fn definition(name: &str, line: usize, exports: &[&str]) -> ComponentDefinition {
        ComponentDefinition {
            name: name.to_owned(),
            line,
            exports: exports.iter().map(|export| (*export).to_owned()).collect(),
        }
    }

    #[test]
    fn components_are_capitalized_or_dotted_tags() {
        let source_code = "const page = (\n  <Card.Root title={<Icon />}>\n    <svg:rect />\n    <item.icon />\n    <div><>{items.map(() => <Row />)}</></div>\n    <my-element />\n  </Card.Root>\n);";
        assert_eq!(
            usages(Language::Tsx, source_code),
            [
                usage("Card.Root", 2, false),
                usage("Icon", 2, false),
                usage("item.icon", 4, false),
                usage("Row", 5, false),
            ]
        );
    }

    #[test]
    fn jsx_in_javascript_files() {
        assert_eq!(
            usages(
                Language::JavaScript,
                "export const App = () => <Layout><Page /></Layout>;"
            ),
            [usage("Layout", 1, false), usage("Page", 1, false)]
        );
    }

    #[test]
    fn generic_arrow_functions_are_not_elements() {
        let source_code = "const identity = <T,>(value: T) => value;\nconst pair = <First, Second>(a: First, b: Second) => [a, b];";
        assert!(usages(Language::Tsx, source_code).is_empty());
        assert!(usages(Language::TypeScript, "const cast = <Shape>value;").is_empty());
    }

    #[test]
    fn names_bound_by_enclosing_functions_are_local() {
        let source_code = "const Lazy = lazy(() => import('./Lazy'));\nfunction List({ icon: Icon, renderItem: [Item] }, Fallback) {\n  const Selected = selected ? Bold : Plain;\n  return items.map((Row) => (\n    <Icon><Row /><Item /><Selected /><Fallback /><Lazy /><Card /></Icon>\n  ));\n}\nclass Table { render() { for (const Cell of cells) {} try {} catch (Problem) {} return <><Cell /><Problem /></>; } }";
        assert_eq!(
            usages(Language::Tsx, source_code),
            [
                usage("Icon", 5, true),
                usage("Row", 5, true),
                usage("Item", 5, true),
                usage("Selected", 5, true),
                usage("Fallback", 5, true),
                usage("Lazy", 5, false),
                usage("Card", 5, false),
                usage("Cell", 8, true),
                usage("Problem", 8, true),
            ]
        );
    }

    #[test]
    fn a_member_tag_is_local_by_its_first_segment() {
        let source_code = "function Menu({ parts }) { return <parts.Item />; }\nfunction Other() { return <parts.Item />; }";
        assert_eq!(
            usages(Language::Tsx, source_code),
            [usage("parts.Item", 1, true), usage("parts.Item", 2, false)]
        );
    }

    #[test]
    fn capitalized_declarations_containing_jsx_are_components() {
        let source_code = "export function Card() { return <div />; }\nfunction Hidden() { return <p />; }\nexport const Badge = () => <span />, Label = (props) => <label {...props} />;\nexport class Modal extends React.Component { render() { return <div />; } }\nexport const helper = () => <b />;\nexport const Config = { size: 1 };\nexport function Format() { return 'text'; }\nlet Widget = function () { return <i />; };\nexport const ICONS = { close: <X /> }, Header = <h1 />;\nexport const Typed = ((props: Props) => <p />) as FC<Props>;";
        assert_eq!(
            definitions("src/Card.tsx", source_code),
            [
                definition("Card", 1, &["Card"]),
                definition("Hidden", 2, &[]),
                definition("Badge", 3, &["Badge"]),
                definition("Label", 3, &["Label"]),
                definition("Modal", 4, &["Modal"]),
                definition("Widget", 8, &[]),
                definition("Typed", 10, &["Typed"]),
            ]
        );
    }

    #[test]
    fn default_exports_name_their_component() {
        let wrapped = "const Button = forwardRef((props, ref) => <button ref={ref} />);\nconst Item = () => <li />;\nfunction Panel() { return <aside />; }\nexport default memo(Item);\nexport { Button, Panel as SidePanel, Panel as default };";
        assert_eq!(
            definitions("src/parts.jsx", wrapped),
            [
                definition("Button", 1, &["Button"]),
                definition("Item", 2, &["default"]),
                definition("Panel", 3, &["SidePanel", "default"]),
            ]
        );
        assert_eq!(
            definitions(
                "src/Home.page.tsx",
                "export default function () { return <main />; }"
            ),
            [definition("Home", 1, &["default"])]
        );
        assert_eq!(
            definitions(
                "src/App.tsx",
                "export default function App() { return <main />; }"
            ),
            [definition("App", 1, &["default"])]
        );
        assert_eq!(
            definitions(
                "src/connected.tsx",
                "function View() { return <p />; }\nexport default connect(mapState)(View);"
            ),
            [definition("View", 1, &["default"])]
        );
        // Re-exports and default values without JSX define nothing here.
        assert!(
            definitions(
                "src/index.ts",
                "export { default as Card } from './Card';\nexport default { size: 1 };"
            )
            .is_empty()
        );
    }

    #[test]
    fn constants_wrapping_a_component_name_it() {
        let source_code = "function ExcalidrawBase() { return <div />; }\nexport const Excalidraw = React.memo(ExcalidrawBase, areEqual);\nconst Inner = () => <p />;\nconst Memo = memo(Inner);\nconst Connected = connect(state)(Memo);\nexport default Connected;\nexport const Store = createStore(reducer);";
        assert_eq!(
            definitions("src/index.tsx", source_code),
            [
                definition("ExcalidrawBase", 1, &["Excalidraw"]),
                definition("Inner", 3, &["Memo", "Connected", "default"]),
            ]
        );
    }

    #[test]
    fn files_without_jsx_have_no_components() {
        let analysis = analyze_file(
            Language::TypeScript,
            b"export function Service() { return 1; }",
            "src/service.ts",
        );
        assert!(analysis.components.is_empty() && analysis.component_usages.is_empty());
    }
}
