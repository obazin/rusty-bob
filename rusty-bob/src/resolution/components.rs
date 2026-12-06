//! Linking rendered components to the file and name that define them.
//!
//! A tag is resolved through the binding its first segment names: an import
//! (followed through barrels like any other), a name declared at the top of
//! the same file, or a local binding, which renders whatever was passed in.

use serde::Serialize;

use super::PathResolution;
use super::re_exports::{ReExportFollower, ResolvePath};
use crate::analysis::{ComponentUsage, FileAnalysis, ImportPath};
use crate::dependency::DependencyKind;

/// A component rendered somewhere in the tree, and what it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderedComponent {
    /// The rendering file.
    pub source: String,
    pub line: usize,
    /// As written: `Card`, `Select.Root`.
    pub name: String,
    pub target: ComponentTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComponentTarget {
    /// A component of the tree: the file defining it and the name it has
    /// there (`default` for a Svelte component). `item` is `None` when the
    /// tag names a whole module.
    Component { file: String, item: Option<String> },
    /// A component of a package outside the tree: `react-router` and `Link`.
    External { package: String, name: String },
    /// A name bound inside the rendering file (a parameter, a prop, an
    /// `{#each}` item…): it renders whatever it was given.
    Local,
    /// Neither imported nor declared by the file: a global, or an import
    /// that matches no file.
    Unresolved,
}

pub(super) fn resolve_component_usages(
    analyses: &[FileAnalysis],
    resolve: &ResolvePath,
    follower: &ReExportFollower,
) -> Vec<RenderedComponent> {
    analyses
        .iter()
        .flat_map(|analysis| {
            analysis
                .component_usages
                .iter()
                .map(move |usage| RenderedComponent {
                    source: analysis.path.clone(),
                    line: usage.line,
                    name: usage.name.clone(),
                    target: target(analysis, usage, resolve, follower),
                })
        })
        .collect()
}

fn target(
    analysis: &FileAnalysis,
    usage: &ComponentUsage,
    resolve: &ResolvePath,
    follower: &ReExportFollower,
) -> ComponentTarget {
    if usage.bound_locally {
        return ComponentTarget::Local;
    }
    let mut segments = usage.name.split('.');
    let first = segments.next().unwrap_or_default();
    let member = segments.next();
    let here = || ComponentTarget::Component {
        file: analysis.path.clone(),
        item: Some(first.to_owned()),
    };
    // A component defined here cannot share its name with an imported
    // value, only with an imported type (`import type { SortFilterItem }`
    // beside `function SortFilterItem`): the definition is the one rendered.
    if analysis
        .components
        .iter()
        .any(|definition| definition.name == first)
    {
        return here();
    }
    if let Some((kind, path)) = binding(analysis, first) {
        return match resolve(analysis, kind, path) {
            (PathResolution::Files(files), item) => {
                let Some(file) = files.into_iter().next() else {
                    return ComponentTarget::Unresolved;
                };
                // `import * as Select` then `<Select.Root>`: `Root` of the module.
                match item.or_else(|| member.map(str::to_owned)) {
                    Some(item) => {
                        let followed = follower.follow(&file, &item);
                        ComponentTarget::Component {
                            file: followed.target,
                            item: followed.item,
                        }
                    }
                    None => ComponentTarget::Component { file, item: None },
                }
            }
            (PathResolution::External(package), _) => ComponentTarget::External {
                package,
                name: external_name(path, &usage.name),
            },
            (PathResolution::Unresolved, _) => ComponentTarget::Unresolved,
        };
    }
    if analysis
        .declarations
        .iter()
        .any(|declaration| declaration == first)
    {
        here()
    } else {
        ComponentTarget::Unresolved
    }
}

/// The import binding `name` in the file. Side-effect imports and bare
/// `require()` calls bind nothing; re-exports do not bind in the file.
fn binding<'a>(analysis: &'a FileAnalysis, name: &str) -> Option<(DependencyKind, &'a ImportPath)> {
    analysis
        .imports
        .iter()
        .filter(|import| import.kind != DependencyKind::ReExport)
        .flat_map(|import| import.paths.iter().map(|path| (import.kind, path)))
        .filter(|(_, path)| path.item.is_some() || path.alias.is_some())
        .find(|(_, path)| path.local_name() == Some(name))
}

/// The name a package gives a component: `import { Link as RouterLink }`
/// renders `Link`; default and namespace imports keep the written name.
fn external_name(path: &ImportPath, written: &str) -> String {
    match path.item.as_deref() {
        Some(item) if item != "default" => match written.split_once('.') {
            Some((_, rest)) => format!("{item}.{rest}"),
            None => item.to_owned(),
        },
        _ => written.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;
    use crate::resolution::{ResolutionOptions, resolve_dependencies};

    /// `(source, name, target)` of every usage in the tree.
    fn targets(files: &[(&str, &str)]) -> Vec<(String, String, ComponentTarget)> {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        resolve_dependencies(&analyses, &known, &ResolutionOptions::default())
            .component_usages
            .into_iter()
            .map(|usage| (usage.source, usage.name, usage.target))
            .collect()
    }

    fn component(file: &str, item: Option<&str>) -> ComponentTarget {
        ComponentTarget::Component {
            file: file.to_owned(),
            item: item.map(str::to_owned),
        }
    }

    fn external(package: &str, name: &str) -> ComponentTarget {
        ComponentTarget::External {
            package: package.to_owned(),
            name: name.to_owned(),
        }
    }

    fn row(source: &str, name: &str, target: ComponentTarget) -> (String, String, ComponentTarget) {
        (source.to_owned(), name.to_owned(), target)
    }

    #[test]
    fn imports_are_followed_to_the_defining_file() {
        let page = "src/routes/+page.svelte";
        assert_eq!(
            targets(&[
                (
                    page,
                    "<script>\n  import Header from '$lib/Header.svelte';\n  import { Button } from '$lib';\n  import * as Card from '$lib/card';\n  import { CardTitle } from '$lib/card';\n</script>\n<Header /><Button /><Card.Root><CardTitle /></Card.Root>",
                ),
                ("src/lib/Header.svelte", "<header />"),
                (
                    "src/lib/index.ts",
                    "export { default as Button } from './Button.svelte';"
                ),
                ("src/lib/Button.svelte", "<button />"),
                (
                    "src/lib/card/index.ts",
                    "import Root from './card.svelte';\nimport Title from './card-title.svelte';\nexport { Root, Root as Card, Title as CardTitle };",
                ),
                ("src/lib/card/card.svelte", "<div />"),
                ("src/lib/card/card-title.svelte", "<h3 />"),
                ("svelte.config.js", ""),
            ]),
            [
                row(
                    page,
                    "Header",
                    component("src/lib/Header.svelte", Some("default"))
                ),
                row(
                    page,
                    "Button",
                    component("src/lib/Button.svelte", Some("default"))
                ),
                row(
                    page,
                    "Card.Root",
                    component("src/lib/card/card.svelte", Some("default"))
                ),
                row(
                    page,
                    "CardTitle",
                    component("src/lib/card/card-title.svelte", Some("default"))
                ),
            ]
        );
    }

    #[test]
    fn react_imports_lazy_components_and_same_file_helpers() {
        let app = "src/App.tsx";
        assert_eq!(
            targets(&[
                (
                    app,
                    "import Logo from './logo.svg?react';\nimport { Panel as Side } from './Panel';\nimport './Ghost';\nconst Settings = lazy(() => import('./Settings'));\nconst Styled = styled.div``;\nfunction Row() { return <tr />; }\nexport function App({ Slot }) {\n  return <Side><Logo /><Settings /><Row /><Styled /><Slot /><Ghost /><Missing /></Side>;\n}",
                ),
                ("src/logo.svg", "<svg />"),
                ("src/Panel.tsx", "export const Panel = () => <aside />;"),
                ("src/Ghost.tsx", "export const Ghost = () => <i />;"),
                (
                    "src/Settings.tsx",
                    "export default function Settings() { return <form />; }"
                ),
            ]),
            [
                row(app, "Side", component("src/Panel.tsx", Some("Panel"))),
                row(app, "Logo", component("src/logo.svg", Some("default"))),
                row(
                    app,
                    "Settings",
                    component("src/Settings.tsx", Some("default"))
                ),
                row(app, "Row", component(app, Some("Row"))),
                row(app, "Styled", component(app, Some("Styled"))),
                row(app, "Slot", ComponentTarget::Local),
                // A side-effect import binds nothing.
                row(app, "Ghost", ComponentTarget::Unresolved),
                row(app, "Missing", ComponentTarget::Unresolved),
            ]
        );
    }

    #[test]
    fn package_components_keep_the_name_the_package_gives_them() {
        let app = "src/App.jsx";
        assert_eq!(
            targets(&[(
                app,
                "import { Link as RouterLink } from 'react-router';\nimport * as Popover from 'radix-ui/popover';\nimport Helmet from 'react-helmet';\nimport { motion } from 'motion/react';\nimport Missing from './Missing';\nexport const App = () => <><RouterLink /><Popover.Root /><Helmet /><motion.div /><Missing /></>;",
            )]),
            [
                row(app, "RouterLink", external("react-router", "Link")),
                row(app, "Popover.Root", external("radix-ui", "Popover.Root")),
                row(app, "Helmet", external("react-helmet", "Helmet")),
                row(app, "motion.div", external("motion", "motion.div")),
                row(app, "Missing", ComponentTarget::Unresolved),
            ]
        );
    }

    #[test]
    fn a_namespace_rendered_whole_names_the_module() {
        assert_eq!(
            targets(&[
                (
                    "src/App.tsx",
                    "import * as Icons from './icons';\nexport const App = () => <Icons />;"
                ),
                ("src/icons.tsx", "export const Close = () => <svg />;"),
            ]),
            [row(
                "src/App.tsx",
                "Icons",
                component("src/icons.tsx", None)
            )]
        );
    }

    #[test]
    fn a_component_defined_here_wins_over_an_imported_type_of_its_name() {
        let file = "components/filter/item.tsx";
        assert_eq!(
            targets(&[
                (
                    file,
                    "import type { SortFilterItem } from './types';\nfunction SortFilterItem({ item }: { item: SortFilterItem }) {\n  return <a>{item.title}</a>;\n}\nexport function FilterItem({ item }) {\n  return <SortFilterItem item={item} />;\n}",
                ),
                (
                    "components/filter/types.ts",
                    "export type SortFilterItem = { title: string };"
                ),
            ]),
            [row(
                file,
                "SortFilterItem",
                component(file, Some("SortFilterItem"))
            )]
        );
    }
}
