//! Svelte components: the `<script>` blocks are JavaScript or TypeScript,
//! parsed in place so that lines and byte offsets stay those of the component.
//!
//! The markup and styles are not analysed: they cannot import anything, and
//! the expressions in the markup are not functions of the component.

use tree_sitter::{Point, Range};

/// Where a component's code is, and what it is written in.
pub(super) struct Scripts {
    /// The contents of the instance and module scripts, in document order.
    pub(super) ranges: Vec<Range>,
    /// Whether any script is `lang="ts"`; one grammar parses them all.
    pub(super) typescript: bool,
}

/// Finds the component's scripts: `<script>` blocks outside comments,
/// styles and `<svelte:head>` (whose scripts are left in the page as
/// written), without a `src` and holding JavaScript or TypeScript.
pub(super) fn scripts(source_code: &[u8]) -> Scripts {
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
    use super::scripts;
    use crate::analysis::{Language, Weakness};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;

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
        assert_eq!(analysis.declarations, ["default", "Size", "label"]);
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
