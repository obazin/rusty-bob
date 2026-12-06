//! Rules shared by the markup languages: which tags name components, what
//! a `<script>` holds, which elements are drawings.

use tree_sitter::Node;

use super::node_text;

/// Whether a tag names a component rather than an HTML element: a
/// capitalized name (`Card`) or a dotted path (`Icons.Close`, `item.icon`).
/// Namespaced (`svg:rect`, `svelte:head`) and custom elements (`my-card`) do not.
pub(super) fn is_component_name(name: &str) -> bool {
    if name.contains([':', '-']) {
        return false;
    }
    name.contains('.') || name.starts_with(char::is_uppercase)
}

/// The attributes of a `<script>` tag that say what it holds.
#[derive(Default)]
pub(super) struct ScriptAttributes {
    /// `lang`, lowercased.
    pub(super) language: Option<String>,
    /// `type`, lowercased.
    pub(super) mime_type: Option<String>,
    /// Whether it has a `src`.
    pub(super) source: bool,
}

impl ScriptAttributes {
    /// Those of a parsed start tag (Svelte and HTML grammars).
    pub(super) fn of_tag(start_tag: Node, source_code: &[u8]) -> Self {
        let mut attributes = Self::default();
        for (name, value) in tag_attributes(start_tag, source_code) {
            let value = value.map(|value| value.to_ascii_lowercase());
            match name.as_str() {
                "lang" => attributes.language = value,
                "type" => attributes.mime_type = value,
                "src" => attributes.source = true,
                _ => {}
            }
        }
        attributes
    }

    /// Inline JavaScript or TypeScript, not `<script src>` nor data such as
    /// `type="application/ld+json"` or `type="importmap"`.
    pub(super) fn holds_code(&self) -> bool {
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

    pub(super) fn is_typescript(&self) -> bool {
        matches!(self.language.as_deref(), Some("ts" | "typescript"))
            || matches!(
                self.mime_type.as_deref(),
                Some("text/typescript" | "application/typescript")
            )
    }
}

/// The attributes of a parsed start tag (Svelte and HTML grammars): names
/// lowercased, values as written without quotes; `None` for a bare attribute.
pub(super) fn tag_attributes(start_tag: Node, source_code: &[u8]) -> Vec<(String, Option<String>)> {
    let mut cursor = start_tag.walk();
    start_tag
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "attribute")
        .filter_map(|attribute| {
            let mut cursor = attribute.walk();
            let mut name = None;
            let mut value = None;
            for part in attribute.named_children(&mut cursor) {
                match part.kind() {
                    "attribute_name" => {
                        name = Some(node_text(part, source_code).to_ascii_lowercase())
                    }
                    "attribute_value" => value = Some(node_text(part, source_code)),
                    "quoted_attribute_value" => {
                        value = Some(
                            part.named_child(0)
                                .map(|inner| node_text(inner, source_code))
                                .unwrap_or_default(),
                        );
                    }
                    _ => {}
                }
            }
            Some((name?, value))
        })
        .collect()
}

/// Whether an element is an SVG shape or group. Inside an `<svg>` (a leaf
/// of the markup) or on their own, as icon components draw them, they are
/// artwork, alike from one icon to the next, not markup to factor out.
pub(super) fn is_drawing_shape(tag: &str) -> bool {
    matches!(
        tag,
        "g" | "path"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "rect"
            | "defs"
            | "use"
            | "symbol"
            | "clipPath"
            | "mask"
            | "pattern"
            | "linearGradient"
            | "radialGradient"
            | "stop"
            | "filter"
    )
}

/// The identifiers in a piece of code: `{ icon: Icon, label }` → `icon`,
/// `Icon`, `label`. Used where the grammar keeps a binding as raw text.
pub(super) fn identifiers_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| {
        !(character.is_alphanumeric() || character == '_' || character == '$')
    })
    .filter(|word| word.starts_with(|first: char| !first.is_ascii_digit()))
}

/// A file name up to its first `.`: `src/lib/Card.svelte` → `Card`.
pub(super) fn file_stem(path: &str) -> &str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    file_name.split('.').next().unwrap_or(file_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_names() {
        for name in ["Card", "Icons.Close", "item.icon", "motion.div", "Ü"] {
            assert!(is_component_name(name), "{name}");
        }
        for name in ["div", "svg:rect", "svelte:head", "my-card", "Foo-Bar", ""] {
            assert!(!is_component_name(name), "{name}");
        }
    }

    #[test]
    fn drawing_shapes() {
        for tag in ["g", "path", "clipPath", "linearGradient"] {
            assert!(is_drawing_shape(tag), "{tag}");
        }
        for tag in ["svg", "div", "text", "Path"] {
            assert!(!is_drawing_shape(tag), "{tag}");
        }
    }

    #[test]
    fn identifiers_and_stems() {
        assert_eq!(
            identifiers_in("{ icon: Icon, $label, 2x, _rest }").collect::<Vec<_>>(),
            ["icon", "Icon", "$label", "_rest"]
        );
        assert_eq!(file_stem("src/lib/Card.svelte"), "Card");
        assert_eq!(file_stem("Card.test.tsx"), "Card");
        assert_eq!(file_stem("index"), "index");
    }
}
