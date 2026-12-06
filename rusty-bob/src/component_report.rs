//! How UI components are reused: which are rendered the most widely, which
//! from one place only, which never, and which come from packages.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::analysis::{ComponentDefinition, FileAnalysis};
use crate::resolution::{ComponentTarget, Resolution};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentReport {
    /// Components the tree defines.
    pub definition_count: usize,
    /// Tags rendering a component, of any kind.
    pub usage_count: usize,
    /// Tags rendering a name bound in their own file (a prop, a parameter,
    /// an `{#each}` item): what they render is decided by the caller.
    pub local_usage_count: usize,
    /// Tags whose name is neither imported nor declared by their file.
    pub unresolved_usage_count: usize,
    /// Components of the tree that are rendered, rendered by the most files
    /// first, then the most often.
    pub rendered: Vec<ComponentUse>,
    /// Components with a file of their own rendered from one place only:
    /// abstractions that are not reused (yet), or that split a large component.
    pub single_use: Vec<ComponentUse>,
    /// Defined components that nothing renders, those no other file imports
    /// first: dead code, unless they are passed around as values (routes,
    /// `component={Page}`), which a file importing them suggests. Components
    /// of entry points (pages and layouts of a router, stories, tests) are
    /// rendered by the framework and left out.
    pub unrendered: Vec<UnrenderedComponent>,
    /// Components of packages outside the tree, rendered by the most files first.
    pub external: Vec<ExternalComponent>,
}

/// A component of the tree and how widely it is rendered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentUse {
    /// The defining file.
    pub file: String,
    /// Its declared name, else the name it is rendered by in its file
    /// (`default`), else the file name for a whole module.
    pub name: String,
    /// Where it is defined, when the file declares it as a component.
    pub line: Option<usize>,
    pub usage_count: usize,
    /// Distinct files rendering it.
    pub consumer_file_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnrenderedComponent {
    pub file: String,
    pub name: String,
    pub line: usize,
    /// Distinct other files depending on the defining file.
    pub imported_by: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalComponent {
    pub package: String,
    pub name: String,
    pub usage_count: usize,
    pub consumer_file_count: usize,
}

/// Where one component is rendered.
#[derive(Default)]
struct Renderings<'a> {
    /// The line of its definition, when known.
    line: Option<usize>,
    usage_count: usize,
    consumers: BTreeSet<&'a str>,
}

impl<'a> Renderings<'a> {
    fn add(&mut self, consumer: &'a str) {
        self.usage_count += 1;
        self.consumers.insert(consumer);
    }
}

pub fn component_report(resolution: &Resolution, analyses: &[FileAnalysis]) -> ComponentReport {
    let definitions: HashMap<&str, &[ComponentDefinition]> = analyses
        .iter()
        .map(|analysis| (analysis.path.as_str(), analysis.components.as_slice()))
        .collect();
    let defined_as = |file: &str, item: &str| -> Option<&ComponentDefinition> {
        definitions.get(file)?.iter().find(|definition| {
            definition.name == item || definition.exports.iter().any(|export| export == item)
        })
    };

    let mut rendered: BTreeMap<(String, String), Renderings> = BTreeMap::new();
    let mut external: BTreeMap<(&str, &str), Renderings> = BTreeMap::new();
    let mut local_usage_count = 0;
    let mut unresolved_usage_count = 0;
    for usage in &resolution.component_usages {
        match &usage.target {
            ComponentTarget::Component { file, item } => {
                let definition = item.as_deref().and_then(|item| defined_as(file, item));
                // Without a definition (`import Logo from './logo.svg?react'`),
                // a default export or module goes by its file name.
                let name = match (definition, item.as_deref()) {
                    (Some(definition), _) => definition.name.clone(),
                    (None, Some(item)) if item != "default" => item.to_owned(),
                    (None, _) => file.rsplit('/').next().unwrap_or(file).to_owned(),
                };
                let renderings = rendered.entry((file.clone(), name)).or_default();
                renderings.line = definition.map(|definition| definition.line);
                renderings.add(&usage.source);
            }
            ComponentTarget::External { package, name } => {
                external
                    .entry((package, name))
                    .or_default()
                    .add(&usage.source);
            }
            ComponentTarget::Local => local_usage_count += 1,
            ComponentTarget::Unresolved => unresolved_usage_count += 1,
        }
    }

    // Each use, and whether only other files render it.
    let mut uses: Vec<(ComponentUse, bool)> = rendered
        .iter()
        .map(|((file, name), renderings)| {
            let component = ComponentUse {
                file: file.clone(),
                name: name.clone(),
                line: renderings.line,
                usage_count: renderings.usage_count,
                consumer_file_count: renderings.consumers.len(),
            };
            (component, !renderings.consumers.contains(file.as_str()))
        })
        .collect();
    uses.sort_by(|(left, _), (right, _)| {
        right
            .consumer_file_count
            .cmp(&left.consumer_file_count)
            .then(right.usage_count.cmp(&left.usage_count))
            .then_with(|| (&left.file, &left.name).cmp(&(&right.file, &right.name)))
    });
    let single_use = uses
        .iter()
        .filter(|(component, elsewhere)| *elsewhere && component.usage_count == 1)
        .map(|(component, _)| component.clone())
        .collect();
    let uses: Vec<ComponentUse> = uses.into_iter().map(|(component, _)| component).collect();

    let entry_points: HashSet<&str> = resolution
        .entry_points
        .iter()
        .map(|entry_point| entry_point.path.as_str())
        .collect();
    let mut importers: HashMap<&str, HashSet<&str>> = HashMap::new();
    for dependency in &resolution.dependencies {
        importers
            .entry(&dependency.target)
            .or_default()
            .insert(&dependency.source);
    }
    let mut unrendered: Vec<UnrenderedComponent> = analyses
        .iter()
        .flat_map(|analysis| {
            analysis
                .components
                .iter()
                .map(move |definition| (analysis.path.as_str(), definition))
        })
        .filter(|(file, definition)| {
            !entry_points.contains(file)
                && !rendered.contains_key(&((*file).to_owned(), definition.name.clone()))
        })
        .map(|(file, definition)| UnrenderedComponent {
            file: file.to_owned(),
            name: definition.name.clone(),
            line: definition.line,
            imported_by: importers.get(file).map_or(0, HashSet::len),
        })
        .collect();
    unrendered.sort_by(|left, right| {
        (left.imported_by, &left.file, left.line).cmp(&(right.imported_by, &right.file, right.line))
    });

    let mut external: Vec<ExternalComponent> = external
        .into_iter()
        .map(|((package, name), renderings)| ExternalComponent {
            package: package.to_owned(),
            name: name.to_owned(),
            usage_count: renderings.usage_count,
            consumer_file_count: renderings.consumers.len(),
        })
        .collect();
    external.sort_by(|left, right| {
        right
            .consumer_file_count
            .cmp(&left.consumer_file_count)
            .then(right.usage_count.cmp(&left.usage_count))
            .then_with(|| (&left.package, &left.name).cmp(&(&right.package, &right.name)))
    });

    ComponentReport {
        definition_count: analyses
            .iter()
            .map(|analysis| analysis.components.len())
            .sum(),
        usage_count: resolution.component_usages.len(),
        local_usage_count,
        unresolved_usage_count,
        rendered: uses,
        single_use,
        unrendered,
        external,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;
    use crate::resolution::{ResolutionOptions, resolve_dependencies};

    fn report(files: &[(&str, &str)]) -> ComponentReport {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let resolution = resolve_dependencies(&analyses, &known, &ResolutionOptions::default());
        component_report(&resolution, &analyses)
    }

    fn component_use(
        file: &str,
        name: &str,
        line: Option<usize>,
        usage_count: usize,
        consumer_file_count: usize,
    ) -> ComponentUse {
        ComponentUse {
            file: file.to_owned(),
            name: name.to_owned(),
            line,
            usage_count,
            consumer_file_count,
        }
    }

    fn unrendered(file: &str, name: &str, line: usize, imported_by: usize) -> UnrenderedComponent {
        UnrenderedComponent {
            file: file.to_owned(),
            name: name.to_owned(),
            line,
            imported_by,
        }
    }

    #[test]
    fn components_are_ranked_by_reuse() {
        let report = report(&[
            (
                "src/A.svelte",
                "<script>\n  import Button from './lib/Button.svelte';\n  import Badge from './lib/Badge.svelte';\n  import Icon from '@iconify/svelte';\n</script>\n<Button /><Badge /><Icon />\n{#each items as Item}<Item />{/each}\n<Ghost />",
            ),
            (
                "src/B.svelte",
                "<script>\n  import Button from './lib/Button.svelte';\n  import Icon from '@iconify/svelte';\n</script>\n<Button /><Button /><Icon />",
            ),
            ("src/lib/Button.svelte", "<button />"),
            ("src/lib/Badge.svelte", "<span />"),
            ("src/lib/Old.svelte", "<p />"),
            ("src/lib/Passed.svelte", "<p />"),
            (
                "src/routes.ts",
                "import Passed from './lib/Passed.svelte';\nexport const routes = [Passed];",
            ),
            (
                "src/Table.tsx",
                "function Row() { return <tr />; }\nexport function Table() { return <table><Row /></table>; }",
            ),
        ]);
        assert_eq!(
            (
                report.definition_count,
                report.usage_count,
                report.local_usage_count,
                report.unresolved_usage_count
            ),
            (8, 9, 1, 1)
        );
        assert_eq!(
            report.rendered,
            [
                component_use("src/lib/Button.svelte", "Button", Some(1), 3, 2),
                component_use("src/Table.tsx", "Row", Some(1), 1, 1),
                component_use("src/lib/Badge.svelte", "Badge", Some(1), 1, 1),
            ]
        );
        // `Row` is a helper of the file rendering it, not a single-use abstraction.
        assert_eq!(
            report.single_use,
            [component_use(
                "src/lib/Badge.svelte",
                "Badge",
                Some(1),
                1,
                1
            )]
        );
        assert_eq!(
            report.unrendered,
            [
                unrendered("src/A.svelte", "A", 1, 0),
                unrendered("src/B.svelte", "B", 1, 0),
                unrendered("src/Table.tsx", "Table", 2, 0),
                unrendered("src/lib/Old.svelte", "Old", 1, 0),
                unrendered("src/lib/Passed.svelte", "Passed", 1, 1),
            ]
        );
        assert_eq!(
            report.external,
            [ExternalComponent {
                package: "@iconify/svelte".to_owned(),
                name: "Icon".to_owned(),
                usage_count: 2,
                consumer_file_count: 2,
            }]
        );
    }

    #[test]
    fn targets_without_a_definition_still_count() {
        let report = report(&[
            (
                "src/App.tsx",
                "import Logo from './logo.svg?react';\nimport { Fancy } from './styles';\nimport * as Icons from './icons';\nexport const App = () => <><Logo /><Fancy /><Icons /></>;",
            ),
            ("src/logo.svg", ""),
            ("src/styles.ts", "export const Fancy = styled.div``;"),
            ("src/icons.tsx", "export const Close = () => <svg />;"),
        ]);
        assert_eq!(
            report.rendered,
            [
                component_use("src/icons.tsx", "icons.tsx", None, 1, 1),
                component_use("src/logo.svg", "logo.svg", None, 1, 1),
                component_use("src/styles.ts", "Fancy", None, 1, 1),
            ]
        );
    }

    #[test]
    fn wrapped_and_aliased_components_are_rendered_by_any_of_their_names() {
        let report = report(&[
            (
                "src/App.tsx",
                "import Card, { Fancy, Memo } from './Card';\nexport const App = () => <><Card /><Fancy /><Memo /></>;",
            ),
            (
                "src/Card.tsx",
                "function Base() { return <div />; }\nexport const Memo = memo(Base);\nexport { Memo as Fancy };\nexport default Memo;",
            ),
        ]);
        assert_eq!(
            report.rendered,
            [component_use("src/Card.tsx", "Base", Some(1), 3, 1)]
        );
        assert_eq!(report.unrendered, [unrendered("src/App.tsx", "App", 2, 0)]);
    }

    #[test]
    fn components_of_entry_points_are_rendered_by_their_framework() {
        let report = report(&[
            ("svelte.config.js", ""),
            ("src/routes/+page.svelte", "<h1>Home</h1>"),
            ("src/routes/+layout.svelte", "<slot />"),
            (
                "src/lib/Button.stories.tsx",
                "export const Primary = () => <button />;",
            ),
            ("src/lib/Unused.svelte", "<div />"),
        ]);
        assert_eq!(
            report.unrendered,
            [unrendered("src/lib/Unused.svelte", "Unused", 1, 0)]
        );
    }

    #[test]
    fn an_empty_tree_has_no_components() {
        let report = report(&[]);
        assert_eq!((report.definition_count, report.usage_count), (0, 0));
        assert!(report.rendered.is_empty() && report.unrendered.is_empty());
    }
}
