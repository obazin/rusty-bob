//! HTML pages: the files they load (`<script src>`, `<link href>`,
//! `<img src srcset>`…) and link to, the imports of their inline scripts,
//! and their markup.
//!
//! A reference is recorded as a URL path, which the resolver reads as such:
//! `css/site.css` and `../a.js` are relative (level 1 and up, as for
//! JavaScript `./`), `/src/main.ts` is relative to the site root (level 0,
//! first segment empty), `https://cdn.example.com/x.js` is external (level
//! 0, first segment the host).

use tree_sitter::{Node, Parser, Range};

use super::duplication::{self, MarkupRules, Role};
use super::markup::{ScriptAttributes, is_drawing_shape, tag_attributes};
use super::{Visit, complexity, javascript, node_text, visit_descendants};
use crate::analysis::{FileAnalysis, Import, ImportPath};
use crate::dependency::DependencyKind;

pub(super) fn analyze(source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_html::LANGUAGE.into())
        .expect("the HTML grammar is ABI-compatible with the tree-sitter runtime");
    let Some(tree) = parser.parse(source_code, None) else {
        return;
    };
    let root = tree.root_node();
    let mut scripts = Vec::new();
    visit_descendants(root, |node| {
        if matches!(node.kind(), "element" | "script_element" | "style_element")
            && let Some(tag) = node
                .named_child(0)
                .filter(|tag| matches!(tag.kind(), "start_tag" | "self_closing_tag"))
        {
            let tag_name = tag
                .named_child(0)
                .map(|name| node_text(name, source_code).to_ascii_lowercase())
                .unwrap_or_default();
            let attributes = tag_attributes(tag, source_code);
            for url in referenced_urls(&tag_name, &attributes) {
                analysis.imports.push(reference(&url));
            }
            if node.kind() == "script_element"
                && ScriptAttributes::of_tag(tag, source_code).holds_code()
                && let Some(content) = node
                    .named_child(1)
                    .filter(|content| content.kind() == "raw_text")
            {
                scripts.push(content.range());
            }
        }
        Visit::Descend
    });
    analysis.fingerprints = duplication::fingerprints(root, source_code, &HtmlMarkup);
    for script in scripts {
        analyze_script(script, source_code, analysis);
    }
}

/// Each inline script is parsed on its own, in place: scripts of a page do
/// not form one program (`foo()` then `(function () {})()` would be read as
/// one call).
fn analyze_script(script: Range, source_code: &[u8], analysis: &mut FileAnalysis) {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_javascript::LANGUAGE.into())
        .expect("the JavaScript grammar is ABI-compatible with the tree-sitter runtime");
    parser
        .set_included_ranges(&[script])
        .expect("one range is ordered");
    let Some(tree) = parser.parse(source_code, None) else {
        return;
    };
    let root = tree.root_node();
    javascript::analyze(root, source_code, analysis);
    analysis.functions.extend(complexity::measure_functions(
        root,
        source_code,
        &javascript::COMPLEXITY,
    ));
}

/// The URLs an element loads or links to, as written.
fn referenced_urls(tag: &str, attributes: &[(String, Option<String>)]) -> Vec<String> {
    let value = |name: &str| {
        attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .and_then(|(_, value)| value.as_deref())
    };
    let mut urls: Vec<&str> = Vec::new();
    match tag {
        "script" | "img" | "source" | "video" | "audio" | "iframe" | "embed" | "track" => {
            urls.extend(value("src"));
        }
        "input" if value("type").is_some_and(|kind| kind.eq_ignore_ascii_case("image")) => {
            urls.extend(value("src"));
        }
        "link" => urls.extend(value("href")),
        "object" => urls.extend(value("data")),
        // Links to other pages, not to other sites.
        "a" | "area" => urls.extend(value("href").filter(|href| !is_external(href))),
        _ => {}
    }
    if tag == "video" {
        urls.extend(value("poster"));
    }
    if matches!(tag, "img" | "source") {
        // `srcset="small.png 480w, large.png 2x"`
        urls.extend(
            value("srcset")
                .into_iter()
                .flat_map(|srcset| srcset.split(','))
                .filter_map(|candidate| candidate.split_whitespace().next()),
        );
    }
    urls.into_iter().filter_map(local_or_external).collect()
}

/// The URL without query and fragment, percent-decoded; `None` for what
/// names no file: fragments (`#top`), other schemes (`mailto:`, `data:`,
/// `javascript:`) and templated values (`{{ url }}`, `%PUBLIC_URL%/x`,
/// `%sveltekit.assets%/x`, `*|UNSUB|*`), which only a build fills in.
fn local_or_external(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') || is_templated(url) {
        return None;
    }
    // A scheme, or a `:` a relative URL cannot start with.
    let first_segment = url.split('/').next().unwrap_or_default();
    if first_segment.contains(':') && !is_external(url) {
        return None;
    }
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let path = percent_decoded(&url[..end]);
    (!path.is_empty()).then_some(path)
}

fn is_external(url: &str) -> bool {
    let lowercase = url.to_ascii_lowercase();
    lowercase.starts_with("http://") || lowercase.starts_with("https://") || url.starts_with("//")
}

fn is_templated(url: &str) -> bool {
    if ["{{", "{%", "<%", "${", "*|"]
        .iter()
        .any(|marker| url.contains(marker))
    {
        return true;
    }
    // `%NAME%` between two `%`, but not percent-encoding such as `%E2%80`.
    let parts: Vec<&str> = url.split('%').collect();
    parts.len() > 2
        && parts[1..parts.len() - 1].iter().any(|part| {
            part.len() > 2
                && part.starts_with(|first: char| first.is_ascii_alphabetic())
                && part
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "_.".contains(character))
        })
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match (bytes[index], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// A reference to a URL, as a path the resolver reads as described in the module documentation.
fn reference(url: &str) -> Import {
    let mut path = ImportPath::absolute(Vec::new());
    if let Some(rest) = url
        .strip_prefix("//")
        .or_else(|| url.split_once("://").map(|(_, rest)| rest))
    {
        path.segments = rest.split('/').map(str::to_owned).collect();
    } else if let Some(rest) = url.strip_prefix('/') {
        path.segments = std::iter::once("")
            .chain(rest.split('/'))
            .map(str::to_owned)
            .collect();
    } else {
        path.relative_level = 1;
        let mut segments = url.split('/').peekable();
        while let Some(&segment) = segments.peek() {
            match segment {
                "." => {}
                ".." => path.relative_level += 1,
                _ => break,
            }
            segments.next();
        }
        path.segments = segments.map(str::to_owned).collect();
    }
    Import {
        text: url.to_owned(),
        kind: DependencyKind::Reference,
        paths: vec![path],
    }
}

/// HTML elements; tag and attribute names are compared lowercased.
struct HtmlMarkup;

impl MarkupRules for HtmlMarkup {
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
                let written = tag
                    .named_child(0)
                    .map(|name| node_text(name, source_code))
                    .unwrap_or_default();
                // SVG names are mixed case: `clipPath`.
                if is_drawing_shape(&written) {
                    return Role::Ignored;
                }
                let tag_name = written.to_ascii_lowercase();
                let attributes = tag_attributes(*tag, source_code)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect();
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
            "script_element" | "style_element" | "comment" | "text" | "doctype" | "entity"
            | "erroneous_end_tag" | "ERROR" => Role::Ignored,
            _ => Role::Transparent,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::analysis::{FileAnalysis, Language};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;

    fn analyze(source_code: &str) -> FileAnalysis {
        analyze_file(Language::Html, source_code.as_bytes(), "site/index.html")
    }

    /// The text of every reference, in document order.
    fn references(source_code: &str) -> Vec<String> {
        analyze(source_code)
            .imports
            .into_iter()
            .filter(|import| import.kind == DependencyKind::Reference)
            .map(|import| import.text)
            .collect()
    }

    #[test]
    fn elements_reference_the_files_they_load() {
        let source_code = r#"<!DOCTYPE html>
<html>
<head>
  <script src="js/app.js"></script>
  <link rel="stylesheet" href="css/site.css">
  <LINK REL="icon" HREF="favicon.ico">
</head>
<body>
  <img src="a.png" srcset="a-480.png 480w, a-2x.png 2x">
  <picture><source srcset="b.webp"><img src="b.png"></picture>
  <video src="clip.mp4" poster="poster.jpg"><track src="captions.vtt"></video>
  <audio src="sound.ogg"></audio>
  <iframe src="frame.html"></iframe>
  <embed src="movie.swf">
  <object data="doc.pdf"></object>
  <input type="image" src="button.png"><input type="text" src="ignored.png">
  <a href="about.html">About</a> <a href="https://example.com/">Elsewhere</a>
  <area href="map.html">
  <div src="ignored.png"></div>
</body>
</html>"#;
        assert_eq!(
            references(source_code),
            [
                "js/app.js",
                "css/site.css",
                "favicon.ico",
                "a.png",
                "a-480.png",
                "a-2x.png",
                "b.webp",
                "b.png",
                "clip.mp4",
                "poster.jpg",
                "captions.vtt",
                "sound.ogg",
                "frame.html",
                "movie.swf",
                "doc.pdf",
                "button.png",
                "about.html",
                "map.html",
            ]
        );
    }

    #[test]
    fn urls_that_name_no_file_are_skipped() {
        let source_code = r##"<a href="#top"></a><a href="mailto:a@b.c"></a><a href="tel:123"></a>
<img src="data:image/png;base64,AAAA"><a href="javascript:void(0)"></a><a href=":"></a>
<img src="{{ url_for('static', filename='a.png') }}"><img src="{% static 'a.png' %}">
<img src="<%= asset %>"><img src="${base}/a.png"><link href="%PUBLIC_URL%/favicon.ico">
<link href="%sveltekit.assets%/favicon.png"><a href="*|UNSUB|*"></a><img src="">
<img src="a%20b.png?v=2"><img src="c%E2%80%93d.png"><a href="page.html#part"></a>"##;
        assert_eq!(references(source_code), ["a b.png", "c–d.png", "page.html"]);
    }

    #[test]
    fn urls_are_recorded_as_paths() {
        let analysis = analyze(
            r#"<script src="./a.js"></script><script src="../../b.js"></script>
<script src="/src/main.ts"></script><script src="https://cdn.example.com/lib/c.js"></script>
<script src="//cdn.example.com/d.js"></script><a href="docs/"></a>"#,
        );
        let paths: Vec<(usize, Vec<String>)> = analysis
            .imports
            .iter()
            .map(|import| {
                (
                    import.paths[0].relative_level,
                    import.paths[0].segments.clone(),
                )
            })
            .collect();
        let path = |level: usize, segments: &[&str]| {
            (
                level,
                segments
                    .iter()
                    .map(|segment| (*segment).to_owned())
                    .collect(),
            )
        };
        assert_eq!(
            paths,
            [
                path(1, &["a.js"]),
                path(3, &["b.js"]),
                path(0, &["", "src", "main.ts"]),
                path(0, &["cdn.example.com", "lib", "c.js"]),
                path(0, &["cdn.example.com", "d.js"]),
                path(1, &["docs", ""]),
            ]
        );
    }

    #[test]
    fn inline_scripts_are_analysed_one_by_one() {
        let source_code = "<html>\n<script type=\"module\">\n  import { start } from './main.js';\n  start();\n</script>\n<script>\n  function track(event) { if (event) { send(event); } }\n</script>\n<script>(function () { require('./legacy.js'); })()</script>\n<script type=\"importmap\">{ \"imports\": { \"x\": \"./x.js\" } }</script>\n<script type=\"application/ld+json\">{ \"@type\": \"WebSite\" }</script>\n<script src=\"external.js\">ignored()</script>\n</html>";
        let analysis = analyze(source_code);
        let imports: Vec<(&str, DependencyKind)> = analysis
            .imports
            .iter()
            .map(|import| (import.text.as_str(), import.kind))
            .collect();
        assert_eq!(
            imports,
            [
                ("external.js", DependencyKind::Reference),
                ("./main.js", DependencyKind::Import),
                ("./legacy.js", DependencyKind::Require),
            ]
        );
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
        assert_eq!(functions, [("track", 7, 2), ("<anonymous>", 9, 1)]);
    }

    #[test]
    fn markup_is_fingerprinted_whatever_the_case_of_its_tags() {
        let block = |tags: [&str; 3]| {
            let [list, item, link] = tags;
            format!(
                "<{list}>\n<{item}><{link}></{link}></{item}>\n<{item}><{link}></{link}></{item}>\n</{list}>"
            )
        };
        let lower = analyze(&block(["ul", "li", "a"]));
        let upper = analyze(&block(["UL", "LI", "A"]));
        assert_eq!(lower.fingerprints.len(), 1);
        assert_eq!(lower.fingerprints[0].element_count, 5);
        assert_eq!(
            lower.fingerprints[0].structure,
            upper.fingerprints[0].structure
        );
        // Scripts, styles and drawings are not markup.
        let page = analyze(
            "<div>\n<svg><g><path/></g></svg><script>let a = '<p></p>';</script>\n<style>p {}</style><p></p>\n</div>",
        );
        assert!(page.fingerprints.is_empty());
    }

    #[test]
    fn a_page_declares_nothing_importable_and_defines_no_component() {
        let analysis = analyze("<my-card></my-card><Card></Card>");
        assert!(analysis.components.is_empty() && analysis.component_usages.is_empty());
        assert_eq!(analysis.typing, None);
    }
}
