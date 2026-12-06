//! Rules shared by the markup languages: which tags name components.

/// Whether a tag names a component rather than an HTML element: a
/// capitalized name (`Card`) or a dotted path (`Icons.Close`, `item.icon`).
/// Namespaced (`svg:rect`, `svelte:head`) and custom elements (`my-card`) do not.
pub(super) fn is_component_name(name: &str) -> bool {
    if name.contains([':', '-']) {
        return false;
    }
    name.contains('.') || name.starts_with(char::is_uppercase)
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
