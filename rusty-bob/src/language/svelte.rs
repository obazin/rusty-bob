//! Svelte components: the `<script>` blocks are JavaScript or TypeScript,
//! parsed in place so that lines and byte offsets stay those of the component.
//!
//! The component is parsed with the Svelte grammar to find its scripts. When
//! the grammar has to recover from markup it does not know (newer Svelte
//! syntax, broken markup) and loses a script on the way, a byte scanner
//! finds them instead.

use std::collections::HashSet;

use tree_sitter::{Node, Parser, Point, Range, Tree};

use super::duplication::{self, DYNAMIC_ATTRIBUTE, MarkupRules, Role};
use super::markup::{file_stem, identifiers_in, is_component_name, is_drawing_shape};
use super::node_text;
use crate::analysis::{ComponentDefinition, ComponentUsage, FileAnalysis};

/// Where a component's code is, and what it is written in.
pub(super) struct Scripts {
    /// The contents of the instance and module scripts, in document order.
    pub(super) ranges: Vec<Range>,
    /// Whether any script is `lang="ts"`; one grammar parses them all.
    pub(super) typescript: bool,
}

/// A parsed component.
pub(super) struct Component {
    /// The whole component as the Svelte grammar sees it.
    pub(super) markup: Option<Tree>,
    pub(super) scripts: Scripts,
}

/// Parses a component and finds its scripts: top-level `<script>` blocks
/// (not those in `<svelte:head>`, left in the page as written, nor in
/// comments or styles), without a `src` and holding JavaScript or TypeScript.
pub(super) fn parse(source_code: &[u8]) -> Component {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_svelte_ng::LANGUAGE.into())
        .expect("the Svelte grammar is ABI-compatible with the tree-sitter runtime");
    let Some(tree) = parser.parse(source_code, None) else {
        return Component {
            markup: None,
            scripts: scanned_scripts(source_code),
        };
    };
    let document = tree.root_node();
    let mut scripts = parsed_scripts(document, source_code);
    if document.has_error() {
        let scanned = scanned_scripts(source_code);
        if scanned.ranges.len() > scripts.ranges.len() {
            scripts = scanned;
        }
    }
    Component {
        markup: Some(tree),
        scripts,
    }
}

/// Records the component the file defines and the components its markup renders.
pub(super) fn analyze_markup(
    component: &Component,
    source_code: &[u8],
    analysis: &mut FileAnalysis,
) {
    analysis.components.push(ComponentDefinition {
        name: file_stem(&analysis.path).to_owned(),
        line: 1,
        exports: vec!["default".to_owned()],
    });
    if let Some(markup) = &component.markup {
        analysis.fingerprints =
            duplication::fingerprints(markup.root_node(), source_code, &SvelteMarkup);
        let mut scopes = Vec::new();
        collect_usages(
            markup.root_node(),
            source_code,
            &mut scopes,
            &mut analysis.component_usages,
        );
    }
}

/// The component's markup: elements, and blocks whose content is markup.
struct SvelteMarkup;

impl MarkupRules for SvelteMarkup {
    fn role<'tree>(&self, node: Node<'tree>, source_code: &[u8]) -> Role<'tree> {
        match node.kind() {
            "element" => {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).collect();
                let Some(tag) = children
                    .first()
                    .filter(|tag| matches!(tag.kind(), "start_tag" | "self_closing_tag"))
                else {
                    return Role::Transparent;
                };
                let tag_name = tag
                    .named_child(0)
                    .map(|name| node_text(name, source_code))
                    .unwrap_or_default();
                let mut cursor = tag.walk();
                let attributes = tag
                    .named_children(&mut cursor)
                    .filter(|attribute| attribute.kind() == "attribute")
                    .filter_map(|attribute| attribute.named_child(0))
                    .map(|name| {
                        let name = node_text(name, source_code);
                        // `{name}`, `{...props}`
                        match name.starts_with('{') {
                            true => DYNAMIC_ATTRIBUTE.to_owned(),
                            false => name,
                        }
                    })
                    .collect();
                if is_drawing_shape(&tag_name) {
                    return Role::Ignored;
                }
                // An `<svg>` is a leaf.
                let content = if tag_name == "svg" {
                    Vec::new()
                } else {
                    children[1..]
                        .iter()
                        .copied()
                        .filter(|child| child.kind() != "end_tag")
                        .collect()
                };
                Role::Element {
                    tag: tag_name,
                    attributes,
                    content,
                    detached: Vec::new(),
                }
            }
            "if_statement" | "each_statement" | "await_statement" | "key_statement"
            | "snippet_statement" => {
                let label = match node.kind() {
                    "if_statement" => "if",
                    "each_statement" => "each",
                    "await_statement" => "await",
                    "key_statement" => "key",
                    _ => "snippet",
                };
                let mut cursor = node.walk();
                Role::Block {
                    label,
                    content: node.named_children(&mut cursor).collect(),
                }
            }
            "script_element" | "style_element" | "comment" | "text" | "expression" | "html_tag"
            | "render_tag" | "const_tag" | "debug_tag" | "svelte_raw_text" | "if_start"
            | "else_if_start" | "else_start" | "each_start" | "await_start" | "then_start"
            | "catch_start" | "key_start" | "snippet_start" | "if_end" | "each_end"
            | "await_end" | "key_end" | "snippet_end" | "ERROR" => Role::Ignored,
            _ => Role::Transparent,
        }
    }
}

/// Marks as local the rendered tags naming something the scripts declare
/// rather than import: `let { icon: Icon } = $props()` then `<Icon />`
/// renders whatever the parent passed in.
pub(super) fn mark_script_bindings(analysis: &mut FileAnalysis) {
    let declared: HashSet<&str> = analysis
        .declarations
        .iter()
        .map(String::as_str)
        .filter(|name| *name != "default")
        .collect();
    for usage in &mut analysis.component_usages {
        let first = usage.name.split('.').next().unwrap_or_default();
        usage.bound_locally |= declared.contains(first);
    }
}

/// Walks the markup, keeping the names bound by enclosing blocks
/// (`{#each … as Item}`, `{#await … then Value}`, `{#snippet name(Item)}`,
/// `let:Item`) so that tags naming them are known to be local.
fn collect_usages(
    node: Node,
    source_code: &[u8],
    scopes: &mut Vec<HashSet<String>>,
    usages: &mut Vec<ComponentUsage>,
) {
    let binders = block_binders(node, source_code);
    let scoped = !binders.is_empty();
    if scoped {
        scopes.push(binders);
    }
    if node.kind() == "element"
        && let Some(name) = rendered_component(node, source_code)
    {
        let first = name.split('.').next().unwrap_or_default();
        let bound_locally = scopes.iter().any(|scope| scope.contains(first));
        usages.push(ComponentUsage {
            name,
            line: node.start_position().row + 1,
            bound_locally,
        });
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node
        .named_children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "script_element" | "style_element"))
        .collect();
    for child in children {
        collect_usages(child, source_code, scopes, usages);
    }
    if scoped {
        scopes.pop();
    }
}

/// The component an element renders: its tag when it names a component, or
/// the `this` of `<svelte:component this={Icon}>` when that is a plain name.
/// `<svelte:self>` renders the component itself, which is not a use of it.
fn rendered_component(element: Node, source_code: &[u8]) -> Option<String> {
    let tag = element
        .named_child(0)
        .filter(|tag| matches!(tag.kind(), "start_tag" | "self_closing_tag"))?;
    let tag_name = node_text(tag.named_child(0)?, source_code);
    if tag_name == "svelte:component" {
        let mut cursor = tag.walk();
        let this = tag
            .named_children(&mut cursor)
            .filter(|attribute| attribute.kind() == "attribute")
            .find(|attribute| {
                attribute
                    .named_child(0)
                    .is_some_and(|name| node_text(name, source_code) == "this")
            })?;
        let expression = this
            .named_child(1)
            .filter(|value| value.kind() == "expression")?;
        let written = node_text(expression, source_code);
        let written = written
            .trim_matches(|character| character == '{' || character == '}')
            .trim();
        let is_path = !written.is_empty()
            && written
                .split('.')
                .all(|segment| identifiers_in(segment).next() == Some(segment));
        return is_path.then(|| written.to_owned());
    }
    is_component_name(&tag_name).then_some(tag_name)
}

/// Names bound by a block for its contents.
fn block_binders(node: Node, source_code: &[u8]) -> HashSet<String> {
    let raw_text = |parent: Node, kind: &str| -> Vec<String> {
        let mut cursor = parent.walk();
        parent
            .named_children(&mut cursor)
            .filter(|child| child.kind() == kind)
            .map(|child| node_text(child, source_code))
            .collect()
    };
    let identifiers = |texts: &[String]| -> HashSet<String> {
        texts
            .iter()
            .flat_map(|text| identifiers_in(text))
            .map(str::to_owned)
            .collect()
    };
    match node.kind() {
        // `{#each items as Item, index (Item.id)}`: the item, the index, not the key.
        "each_statement" => node
            .named_child(0)
            .filter(|start| start.kind() == "each_start")
            .and_then(|start| start.child_by_field_name("parameter"))
            .map(|parameter| {
                let text = node_text(parameter, source_code);
                let trimmed = text.trim_end();
                let binding = match trimmed.ends_with(')') {
                    true => trimmed.rfind('(').map_or(trimmed, |key| &trimmed[..key]),
                    false => trimmed,
                };
                identifiers(&[binding.to_owned()])
            })
            .unwrap_or_default(),
        "snippet_statement" => node
            .named_child(0)
            .map(|start| identifiers(&raw_text(start, "svelte_raw_text")))
            .unwrap_or_default(),
        "await_statement" => {
            let mut texts = Vec::new();
            let mut cursor = node.walk();
            for part in node.named_children(&mut cursor) {
                match part.kind() {
                    // `{#await promise then value}`: only what follows `then`/`catch` is bound.
                    "await_start" => {
                        texts.extend(raw_text(part, "svelte_raw_text").into_iter().filter_map(
                            |text| {
                                let after = text
                                    .split_once(" then ")
                                    .or_else(|| text.split_once(" catch "))?
                                    .1;
                                Some(after.to_owned())
                            },
                        ))
                    }
                    "then_block" | "catch_block" => {
                        if let Some(start) = part.named_child(0) {
                            texts.extend(raw_text(start, "svelte_raw_text"));
                        }
                    }
                    _ => {}
                }
            }
            identifiers(&texts)
        }
        "element" => {
            let Some(tag) = node.named_child(0) else {
                return HashSet::new();
            };
            let mut cursor = tag.walk();
            let mut names = HashSet::new();
            for attribute in tag
                .named_children(&mut cursor)
                .filter(|attribute| attribute.kind() == "attribute")
            {
                let Some(name) = attribute.named_child(0) else {
                    continue;
                };
                let name = node_text(name, source_code);
                let Some(bound) = name.strip_prefix("let:") else {
                    continue;
                };
                // `let:item={alias}` binds the alias; `let:item` binds `item`.
                match attribute.named_child(1) {
                    Some(value) => names.extend(identifiers(&[node_text(value, source_code)])),
                    None => {
                        names.insert(bound.to_owned());
                    }
                }
            }
            names
        }
        _ => HashSet::new(),
    }
}

/// The scripts among the top-level elements of a parsed component.
fn parsed_scripts(document: Node, source_code: &[u8]) -> Scripts {
    let mut scripts = Scripts {
        ranges: Vec::new(),
        typescript: false,
    };
    let mut cursor = document.walk();
    for script in document
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "script_element")
    {
        let mut cursor = script.walk();
        let children: Vec<Node> = script.named_children(&mut cursor).collect();
        let attributes = children
            .iter()
            .find(|child| child.kind() == "start_tag")
            .map(|start_tag| parsed_attributes(*start_tag, source_code))
            .unwrap_or_default();
        let content = children
            .iter()
            .find(|child| child.kind() == "raw_text" && child.start_byte() < child.end_byte());
        if let Some(content) = content
            && attributes.holds_code()
        {
            scripts.typescript |= attributes.is_typescript();
            scripts.ranges.push(content.range());
        }
    }
    scripts
}

/// The attributes of a parsed `<script>` start tag that say what it holds.
fn parsed_attributes(start_tag: Node, source_code: &[u8]) -> Attributes {
    let text = |node: Node| String::from_utf8_lossy(&source_code[node.byte_range()]).into_owned();
    let mut attributes = Attributes::default();
    let mut cursor = start_tag.walk();
    for attribute in start_tag
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "attribute")
    {
        let mut cursor = attribute.walk();
        let mut name = None;
        let mut value = None;
        for part in attribute.named_children(&mut cursor) {
            match part.kind() {
                "attribute_name" => name = Some(text(part).to_ascii_lowercase()),
                "attribute_value" => value = Some(text(part).to_ascii_lowercase()),
                "quoted_attribute_value" => {
                    value = Some(
                        part.named_child(0)
                            .map(|inner| text(inner).to_ascii_lowercase())
                            .unwrap_or_default(),
                    );
                }
                _ => {}
            }
        }
        match name.as_deref() {
            Some("lang") => attributes.language = value,
            Some("type") => attributes.mime_type = value,
            Some("src") => attributes.source = true,
            _ => {}
        }
    }
    attributes
}

/// The byte scanner: `<script>` blocks outside comments, styles and `<svelte:head>`.
fn scanned_scripts(source_code: &[u8]) -> Scripts {
    let mut scripts = Scripts {
        ranges: Vec::new(),
        typescript: false,
    };
    let mut position = 0;
    while let Some(offset) = find(source_code, position, b"<") {
        let start = position + offset;
        let rest = &source_code[start..];
        position = if rest.starts_with(b"<!--") {
            skip_past(source_code, start, b"-->")
        } else if let Some(after_name) = tag_name_end(rest, b"<style") {
            skip_past(source_code, start + after_name, b"</style")
        } else if let Some(after_name) = tag_name_end(rest, b"<svelte:head") {
            skip_past(source_code, start + after_name, b"</svelte:head")
        } else if let Some(after_name) = tag_name_end(rest, b"<script") {
            let tag = opening_tag(source_code, start + after_name);
            if tag.self_closing {
                tag.end
            } else {
                let content_end = find(source_code, tag.end, b"</script")
                    .map_or(source_code.len(), |offset| tag.end + offset);
                if tag.attributes.holds_code() && content_end > tag.end {
                    scripts.typescript |= tag.attributes.is_typescript();
                    scripts
                        .ranges
                        .push(range(source_code, tag.end, content_end));
                }
                skip_past(source_code, content_end, b">")
            }
        } else {
            start + 1
        };
    }
    scripts
}

/// The attributes of a `<script>` tag that say what it holds.
#[derive(Default)]
struct Attributes {
    language: Option<String>,
    mime_type: Option<String>,
    source: bool,
}

impl Attributes {
    /// Inline JavaScript or TypeScript, not `<script src>` nor data such as
    /// `type="application/ld+json"`.
    fn holds_code(&self) -> bool {
        !self.source
            && self.mime_type.as_deref().is_none_or(|mime_type| {
                matches!(
                    mime_type,
                    "module"
                        | "text/javascript"
                        | "application/javascript"
                        | "text/typescript"
                        | "application/typescript"
                )
            })
    }

    fn is_typescript(&self) -> bool {
        matches!(self.language.as_deref(), Some("ts" | "typescript"))
            || matches!(
                self.mime_type.as_deref(),
                Some("text/typescript" | "application/typescript")
            )
    }
}

struct OpeningTag {
    attributes: Attributes,
    self_closing: bool,
    /// Just past the closing `>`.
    end: usize,
}

/// Reads the attributes of a tag from just after its name to its `>`.
fn opening_tag(source_code: &[u8], mut position: usize) -> OpeningTag {
    let mut attributes = Attributes::default();
    loop {
        while source_code
            .get(position)
            .is_some_and(u8::is_ascii_whitespace)
        {
            position += 1;
        }
        match &source_code[position.min(source_code.len())..] {
            [] => {
                return OpeningTag {
                    attributes,
                    self_closing: false,
                    end: source_code.len(),
                };
            }
            [b'>', ..] => {
                return OpeningTag {
                    attributes,
                    self_closing: false,
                    end: position + 1,
                };
            }
            [b'/', b'>', ..] => {
                return OpeningTag {
                    attributes,
                    self_closing: true,
                    end: position + 2,
                };
            }
            _ => {}
        }
        let name_start = position;
        while source_code
            .get(position)
            .is_some_and(|&byte| !byte.is_ascii_whitespace() && !matches!(byte, b'=' | b'>' | b'/'))
        {
            position += 1;
        }
        if position == name_start {
            // A stray `/` inside the tag.
            position += 1;
            continue;
        }
        let name = String::from_utf8_lossy(&source_code[name_start..position]).to_ascii_lowercase();
        let value = if source_code.get(position) == Some(&b'=') {
            let (value, end) = attribute_value(source_code, position + 1);
            position = end;
            Some(value)
        } else {
            None
        };
        match name.as_str() {
            "lang" => attributes.language = value.map(|value| value.to_ascii_lowercase()),
            "type" => attributes.mime_type = value.map(|value| value.to_ascii_lowercase()),
            "src" => attributes.source = true,
            _ => {}
        }
    }
}

/// A quoted or bare attribute value starting at `position`, and where it ends.
fn attribute_value(source_code: &[u8], position: usize) -> (String, usize) {
    let (start, end, next) = match source_code.get(position) {
        Some(&quote @ (b'"' | b'\'')) => {
            let start = position + 1;
            let end = find(source_code, start, &[quote])
                .map_or(source_code.len(), |offset| start + offset);
            (start, end, (end + 1).min(source_code.len()))
        }
        _ => {
            let mut end = position;
            while source_code
                .get(end)
                .is_some_and(|&byte| !byte.is_ascii_whitespace() && byte != b'>')
            {
                end += 1;
            }
            (position, end, end)
        }
    };
    (
        String::from_utf8_lossy(&source_code[start..end]).into_owned(),
        next,
    )
}

/// The length of `name` (such as `<script`) when `text` opens that tag:
/// the name, ASCII case ignored, followed by whitespace, `>` or `/`.
fn tag_name_end(text: &[u8], name: &[u8]) -> Option<usize> {
    let starts_with_name = text
        .get(..name.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name));
    let ends_there = text
        .get(name.len())
        .is_some_and(|&byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'));
    (starts_with_name && ends_there).then_some(name.len())
}

/// The offset from `position` of the first `needle`, ASCII case ignored.
fn find(haystack: &[u8], position: usize, needle: &[u8]) -> Option<usize> {
    haystack
        .get(position..)?
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// Just past the first `needle` at or after `position`, else the end.
fn skip_past(haystack: &[u8], position: usize, needle: &[u8]) -> usize {
    find(haystack, position, needle)
        .map_or(haystack.len(), |offset| position + offset + needle.len())
}

fn range(source_code: &[u8], start: usize, end: usize) -> Range {
    Range {
        start_byte: start,
        end_byte: end,
        start_point: point(source_code, start),
        end_point: point(source_code, end),
    }
}

/// The row and byte column of `offset`, both counted from zero.
fn point(source_code: &[u8], offset: usize) -> Point {
    let before = &source_code[..offset];
    let line_start = before
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |newline| newline + 1);
    Point {
        row: before.iter().filter(|&&byte| byte == b'\n').count(),
        column: offset - line_start,
    }
}

#[cfg(test)]
mod tests {
    use super::SvelteMarkup;
    use crate::analysis::{ComponentDefinition, Language, Weakness};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;
    use crate::language::duplication;

    fn scripts(source_code: &[u8]) -> super::Scripts {
        super::parse(source_code).scripts
    }

    fn script_texts(source_code: &str) -> Vec<&str> {
        scripts(source_code.as_bytes())
            .ranges
            .iter()
            .map(|range| &source_code[range.start_byte..range.end_byte])
            .collect()
    }

    #[test]
    fn finds_the_instance_and_module_scripts() {
        let source_code = "<script module>\nexport const a = 1;\n</script>\n\n<script>\nlet b = 2;\n</script>\n\n<p>{b}</p>\n";
        assert_eq!(
            script_texts(source_code),
            ["\nexport const a = 1;\n", "\nlet b = 2;\n"]
        );
        assert!(!scripts(source_code.as_bytes()).typescript);
    }

    #[test]
    fn leaves_out_comments_styles_the_head_and_non_code() {
        let source_code = r#"<!-- <script>commented()</script> -->
<svelte:head>
  <script>window.dataLayer = [];</script>
</svelte:head>
<script type="application/ld+json">{"@context": "https://schema.org"}</script>
<script src="/analytics.js"></script>
<script lang="ts" generics="T extends string">let kept: T;</script>
<style>p::after { content: "<script>"; }</style>
"#;
        assert_eq!(script_texts(source_code), ["let kept: T;"]);
        assert!(scripts(source_code.as_bytes()).typescript);
    }

    #[test]
    fn empty_scripts_hold_no_code() {
        assert!(script_texts("<script></script>\n<script lang=\"ts\"></script>").is_empty());
        assert_eq!(script_texts("<script></script><script> </script>"), [" "]);
    }

    #[test]
    fn a_closing_tag_inside_a_string_ends_the_script_as_in_html() {
        assert_eq!(
            script_texts("<script>let tag = '</script>';</script>"),
            ["let tag = '"]
        );
    }

    #[test]
    fn syntax_the_grammar_does_not_know_keeps_the_scripts() {
        let source_code = "<script lang=\"ts\">\n  import Tooltip from './Tooltip.svelte';\n</script>\n<div {@attach tooltip}><Tooltip /></div>\n";
        assert_eq!(
            script_texts(source_code),
            ["\n  import Tooltip from './Tooltip.svelte';\n"]
        );
    }

    #[test]
    fn scripts_lost_by_the_grammar_are_scanned() {
        // An unclosed block makes the grammar swallow what follows.
        for source_code in [
            "<p>{#if open}</p>\n<script>\n  let count = 0;\n</script>\n",
            "<div class=\"{a\" <Foo\n<script>\n  let count = 0;\n</script>\n",
        ] {
            assert_eq!(script_texts(source_code), ["\n  let count = 0;\n"]);
            let analysis = analyze_file(Language::Svelte, source_code.as_bytes(), "src/A.svelte");
            assert_eq!(analysis.declarations, ["default", "count"]);
        }
    }

    /// `(name, line, bound_locally)` of every usage.
    fn usages(source_code: &str) -> Vec<(String, usize, bool)> {
        analyze_file(
            Language::Svelte,
            source_code.as_bytes(),
            "src/lib/List.svelte",
        )
        .component_usages
        .into_iter()
        .map(|usage| (usage.name, usage.line, usage.bound_locally))
        .collect()
    }

    fn usage(name: &str, line: usize, bound_locally: bool) -> (String, usize, bool) {
        (name.to_owned(), line, bound_locally)
    }

    #[test]
    fn a_component_defines_itself_by_its_file_name() {
        let analysis = analyze_file(Language::Svelte, b"<p>hi</p>", "src/lib/Card.svelte");
        assert_eq!(
            analysis.components,
            [ComponentDefinition {
                name: "Card".to_owned(),
                line: 1,
                exports: vec!["default".to_owned()],
            }]
        );
    }

    #[test]
    fn components_rendered_by_the_markup() {
        let source_code = "<script>\n  import Card from './Card.svelte';\n  import * as Select from '$lib/select';\n</script>\n<Card>\n  <Select.Root><Select.Item /></Select.Root>\n  <div><my-element /><svg:rect /><svelte:head><Meta /></svelte:head></div>\n</Card>\n<style>\n  Card { color: red; }\n</style>\n";
        assert_eq!(
            usages(source_code),
            [
                usage("Card", 5, false),
                usage("Select.Root", 6, false),
                usage("Select.Item", 6, false),
                usage("Meta", 7, false),
            ]
        );
    }

    #[test]
    fn dynamic_and_self_components() {
        let source_code = "<svelte:component this={Icon} />\n<svelte:component this={icons.Close} size={2} />\n<svelte:component this={open ? Open : Closed} />\n<svelte:self />\n<svelte:element this=\"div\" />";
        assert_eq!(
            usages(source_code),
            [usage("Icon", 1, false), usage("icons.Close", 2, false)]
        );
    }

    #[test]
    fn names_bound_by_blocks_are_local() {
        let source_code = "{#each items as Item, index (Item.id)}\n  <Item /><Card />\n{/each}\n{#each entries as { icon: Icon }}<Icon />{/each}\n{#await load then Module}\n  <Module />\n{:catch Problem}\n  <Problem />\n{/await}\n{#await load}<Spinner />{:then View}<View />{/await}\n{#snippet row(Cell, value)}<Cell {value} />{/snippet}\n{@render row(Card)}\n<List let:Entry let:item={Alias}><Entry /><Alias /></List>\n<Entry />";
        assert_eq!(
            usages(source_code),
            [
                usage("Item", 2, true),
                usage("Card", 2, false),
                usage("Icon", 4, true),
                usage("Module", 6, true),
                usage("Problem", 8, true),
                usage("Spinner", 10, false),
                usage("View", 10, true),
                usage("Cell", 11, true),
                usage("List", 13, false),
                usage("Entry", 13, true),
                usage("Alias", 13, true),
                usage("Entry", 14, false),
            ]
        );
    }

    #[test]
    fn names_declared_by_the_scripts_are_local() {
        let source_code = "<script lang=\"ts\">\n  import Card from './Card.svelte';\n  let { icon: Icon, parts } = $props();\n  const Chosen = open ? Card : null;\n</script>\n<Card /><Icon /><parts.Header /><Chosen />";
        assert_eq!(
            usages(source_code),
            [
                usage("Card", 6, false),
                usage("Icon", 6, true),
                usage("parts.Header", 6, true),
                usage("Chosen", 6, true),
            ]
        );
    }

    /// `(structure, element_count, parent)` of every element subtree of a component.
    fn candidates(source_code: &str) -> Vec<(u64, usize, Option<usize>)> {
        let component = super::parse(source_code.as_bytes());
        let markup = component.markup.expect("parsed");
        duplication::candidates(markup.root_node(), source_code.as_bytes(), &SvelteMarkup)
            .into_iter()
            .map(|candidate| {
                (
                    candidate.structure,
                    candidate.element_count,
                    candidate.parent,
                )
            })
            .collect()
    }

    fn structure(source_code: &str) -> u64 {
        candidates(source_code)[0].0
    }

    #[test]
    fn blocks_belong_to_the_enclosing_element() {
        let counts = |source_code: &str| -> Vec<(usize, Option<usize>)> {
            candidates(source_code)
                .into_iter()
                .map(|(_, count, parent)| (count, parent))
                .collect()
        };
        assert_eq!(
            counts("<div>{#if a}<p></p>{:else}<span></span>{/if}</div>"),
            [(3, None), (1, Some(0)), (1, Some(0))]
        );
        assert_eq!(
            counts("<ul>{#each items as item}<li><a></a></li>{/each}</ul>"),
            [(3, None), (2, Some(0)), (1, Some(1))]
        );
        assert_ne!(
            structure("<div>{#each items as item}<p></p>{/each}</div>"),
            structure("<div>{#if open}<p></p>{/if}</div>")
        );
    }

    #[test]
    fn shorthands_and_spreads_are_one_dynamic_attribute() {
        assert_eq!(
            structure("<Card {name} />"),
            structure("<Card {...props} />")
        );
        assert_ne!(
            structure("<Card {name} />"),
            structure("<Card name={name} />")
        );
        assert_eq!(
            structure("<button on:click={go} class:on>Go</button>"),
            structure("<button class:on on:click={stop}>Stop</button>")
        );
    }

    #[test]
    fn texts_expressions_scripts_and_drawings_are_not_markup() {
        assert_eq!(
            structure("<p>Hello {name} {@html raw}<!-- note --></p>"),
            structure("<p>Bye</p>")
        );
        assert!(candidates("<script>let a = '<p></p>';</script><style>p {}</style>").is_empty());
        let counts: Vec<usize> = candidates("<button><svg><path /></svg></button><g><path /></g>")
            .into_iter()
            .map(|(_, count, _)| count)
            .collect();
        assert_eq!(counts, [2, 1]);
    }

    #[test]
    fn a_component_without_a_script_only_has_its_default_export() {
        let analysis = analyze_file(Language::Svelte, b"<h1>Hello</h1>\n", "src/Hello.svelte");
        assert_eq!(analysis.declarations, ["default"]);
        assert!(analysis.imports.is_empty());
        assert!(analysis.functions.is_empty());
        assert_eq!(analysis.typing, None);
    }

    #[test]
    fn scripts_are_analysed_with_lines_of_the_component() {
        let source_code = r#"<script lang="ts" module>
  export type Size = 'small' | 'large';
</script>

<script lang="ts">
  import Icon from './Icon.svelte';
  import { format } from '$lib/format';

  let { size }: { size: Size } = $props();

  function label(text) {
    if (size === 'small') {
      return format(text);
    }
    return text;
  }
</script>

<button onclick={() => label('a')}><Icon /></button>
"#;
        let analysis = analyze_file(
            Language::Svelte,
            source_code.as_bytes(),
            "src/lib/Button.svelte",
        );
        let imports: Vec<(&str, DependencyKind)> = analysis
            .imports
            .iter()
            .map(|import| (import.text.as_str(), import.kind))
            .collect();
        assert_eq!(
            imports,
            [
                ("./Icon.svelte", DependencyKind::Import),
                ("$lib/format", DependencyKind::Import)
            ]
        );
        assert_eq!(analysis.declarations, ["default", "Size", "size", "label"]);
        let functions: Vec<(&str, usize, usize)> = analysis
            .functions
            .iter()
            .map(|function| {
                (
                    function.name.as_str(),
                    function.line,
                    function.cyclomatic_complexity,
                )
            })
            .collect();
        assert_eq!(functions, [("label", 11, 2)]);
        let typing = analysis.typing.expect("TypeScript scripts are typed");
        let weak: Vec<(Option<&str>, Weakness, usize)> = typing
            .weak_slots
            .iter()
            .map(|slot| (slot.parameter.as_deref(), slot.weakness, slot.line))
            .collect();
        assert_eq!(weak, [(Some("text"), Weakness::Missing, 11)]);
    }

    #[test]
    fn javascript_scripts_are_not_typed() {
        let analysis = analyze_file(
            Language::Svelte,
            b"<script>\n  function f(a) {}\n</script>\n",
            "src/A.svelte",
        );
        assert_eq!(analysis.typing, None);
        assert_eq!(analysis.functions.len(), 1);
    }
}
