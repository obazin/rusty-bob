//! The interactive HTML report: one self-contained page drawing the internal
//! file graph, the external package graph and the UI component graph with
//! sigma.js.
//!
//! Every asset is compiled into the binary and inlined into the page, so the
//! report opens offline, from a CI artifact or an email attachment alike.

use rusty_bob::{ComponentGraph, DependencyGraph, ExternalGraph};
use serde::Serialize;

const TEMPLATE: &str = include_str!("../assets/report/template.html");
const STYLE: &str = include_str!("../assets/report/report.css");
const APPLICATION: &str = include_str!("../assets/report/report.js");
/// graphology 0.26.0, the graph model sigma draws.
const GRAPHOLOGY: &str = include_str!("../assets/report/vendor/graphology.umd.min.js");
/// graphology-library 0.8.0: Louvain communities and the ForceAtlas2 worker.
const GRAPHOLOGY_LIBRARY: &str = include_str!("../assets/report/vendor/graphology-library.min.js");
/// sigma 4.0.6, the WebGL renderer.
const SIGMA: &str = include_str!("../assets/report/vendor/sigma.min.js");

#[derive(Serialize)]
struct ReportData<'a> {
    title: &'a str,
    internal: &'a DependencyGraph,
    external: &'a ExternalGraph,
    components: &'a ComponentGraph,
}

/// The report page for the repository named `title`.
///
/// The output depends only on its inputs: no timestamp, no absolute path.
pub fn render(
    title: &str,
    internal: &DependencyGraph,
    external: &ExternalGraph,
    components: &ComponentGraph,
) -> String {
    let data = ReportData {
        title,
        internal,
        external,
        components,
    };
    let data = serde_json::to_string(&data).expect("graphs serialize to JSON");
    let escaped_title = escape_html(title);
    fill(
        TEMPLATE,
        &[
            ("TITLE", &escaped_title),
            ("STYLE", STYLE),
            ("DATA", &escape_json_for_script(&data)),
            ("GRAPHOLOGY", &escape_script(GRAPHOLOGY)),
            ("GRAPHOLOGY_LIBRARY", &escape_script(GRAPHOLOGY_LIBRARY)),
            ("SIGMA", &escape_script(SIGMA)),
            ("APPLICATION", &escape_script(APPLICATION)),
        ],
    )
}

/// Replaces each `{{NAME}}` of `template` with its value in one pass, so a
/// value containing `{{…}}` is never substituted again.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let capacity = template.len() + values.iter().map(|(_, value)| value.len()).sum::<usize>();
    let mut output = String::with_capacity(capacity);
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start..].find("}}") else {
            break;
        };
        let name = &rest[start + 2..start + length];
        match values.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => {
                output.push_str(&rest[..start]);
                output.push_str(value);
            }
            None => output.push_str(&rest[..start + length + 2]),
        }
        rest = &rest[start + length + 2..];
    }
    output.push_str(rest);
    output
}

fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// JSON safe inside a `<script>` element: `<`, `>` and `&` only occur inside
/// JSON strings, where their `\u` escapes mean the same, so no file name can
/// close the element or open an HTML comment.
fn escape_json_for_script(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// JavaScript safe inside a `<script>` element. `</script` and `<!--` can only
/// appear in strings, regular expressions or comments of these scripts, where
/// `<\/script` and `<\!--` mean the same.
fn escape_script(script: &str) -> String {
    let mut escaped = String::with_capacity(script.len());
    let mut rest = script;
    while let Some(position) = rest.find('<') {
        escaped.push_str(&rest[..position]);
        let tail = &rest[position..];
        if tail
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("</script"))
        {
            escaped.push_str("<\\/");
            rest = &tail[2..];
        } else if tail.starts_with("<!--") {
            escaped.push_str("<\\!");
            rest = &tail[2..];
        } else {
            escaped.push('<');
            rest = &tail[1..];
        }
    }
    escaped.push_str(rest);
    escaped
}

#[cfg(test)]
mod tests {
    use rusty_bob::{
        ComponentEdge, ComponentNode, Dependency, DependencyKind, ExternalImport, Layer,
        dependency_graph, external_graph,
    };

    use super::*;

    fn sample_report(file_name: &str) -> String {
        let internal = dependency_graph(
            &[Dependency::new(file_name, "lib.rs", DependencyKind::Use)],
            0,
        );
        let external = external_graph(
            &[ExternalImport {
                source: file_name.to_owned(),
                package: "serde".to_owned(),
                text: "serde::Serialize".to_owned(),
                kind: DependencyKind::Use,
            }],
            0,
        );
        let node = |name: &str, layer| ComponentNode {
            name: name.to_owned(),
            layer,
            area: "src".to_owned(),
            components: Vec::new(),
        };
        let components = ComponentGraph {
            nodes: vec![
                node("src/atoms/Button.svelte", Some(Layer::Atom)),
                node("src/Logo.svelte", None),
            ],
            edges: vec![ComponentEdge {
                source: 0,
                target: 1,
                usage_count: 2,
                components: vec!["Logo".to_owned()],
                upward: false,
            }],
        };
        render("<repository>", &internal, &external, &components)
    }

    #[test]
    fn report_is_a_self_contained_page() {
        let report = sample_report("main.rs");
        assert!(report.starts_with("<!doctype html>"));
        assert!(!report.contains("{{"), "every marker is filled");
        for attribute in ["src=\"http", "href=\"http", "src='http", "href='http"] {
            assert!(
                !report.contains(attribute),
                "loads nothing from the network"
            );
        }
        assert!(report.contains("&lt;repository&gt; · dependency graph"));
        assert!(report.contains("\"name\":\"main.rs\""));
        assert!(report.contains("\"name\":\"serde\",\"kind\":\"package\""));
        assert!(report.contains("\"name\":\"src/atoms/Button.svelte\",\"layer\":\"atom\""));
        assert!(report.contains("\"layer\":null"));
        assert!(report.contains("id=\"view-components\""));
    }

    #[test]
    fn file_names_cannot_break_out_of_the_data_element() {
        let report = sample_report("</script><!--<b>.ts");
        assert!(report.contains("\\u003c/script\\u003e\\u003c!--\\u003cb\\u003e.ts"));
        let data_start = report.find("id=\"report-data\">").expect("data element");
        let data_end = data_start + report[data_start..].find("</script>").expect("closing tag");
        assert!(!report[data_start..data_end].contains("<!--"));
    }

    #[test]
    fn scripts_cannot_close_their_element() {
        for script in [GRAPHOLOGY, GRAPHOLOGY_LIBRARY, SIGMA, APPLICATION] {
            let escaped = escape_script(script).to_ascii_lowercase();
            assert!(!escaped.contains("</script") && !escaped.contains("<!--"));
        }
        assert_eq!(
            escape_script("a = '</SCRIPT>' + '<!--' + '<b>';"),
            "a = '<\\/SCRIPT>' + '<\\!--' + '<b>';"
        );
    }

    #[test]
    fn markers_are_filled_once() {
        assert_eq!(
            fill("{{A}} {{B}} {{UNKNOWN}} {{", &[("A", "{{B}}"), ("B", "b")]),
            "{{B}} b {{UNKNOWN}} {{"
        );
    }

    #[test]
    fn report_is_deterministic() {
        assert_eq!(sample_report("main.rs"), sample_report("main.rs"));
    }
}
