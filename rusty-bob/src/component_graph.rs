//! The graph of UI components: which files render components of which, with
//! the layer of each file in an atomic design.
//!
//! The layer comes from the folder a file sits in, the nearest one naming a
//! layer: `atoms`, `molecules`, `organisms`, `templates` (or `layouts`) and
//! `pages` (or `screens`, `views`), singular or plural; above them, the
//! routes a framework renders by their place. A component rendering one of a
//! higher layer, an atom rendering a molecule, turns the design upside down:
//! such renders are flagged.
//!
//! Tests and stories render components to check or show them, not to build
//! the interface, and are left out.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use crate::analysis::FileAnalysis;
use crate::resolution::{ComponentTarget, EntryPointKind, Resolution};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentGraph {
    /// Sorted by name.
    pub nodes: Vec<ComponentNode>,
    /// Sorted by source, then target.
    pub edges: Vec<ComponentEdge>,
}

/// A file defining or rendering components.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentNode {
    pub name: String,
    /// `None` for a file outside the layer folders.
    pub layer: Option<Layer>,
    /// Where its layer folders live, which names a feature or a design
    /// system: `src/lib/features/board` for
    /// `src/lib/features/board/molecules/Square.svelte`; the routes folder
    /// for a route; the file's directory for a file without a layer.
    pub area: String,
    /// The components it defines, sorted.
    pub components: Vec<String>,
}

/// The layers of an atomic design, from the smallest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Atom,
    Molecule,
    Organism,
    Template,
    Page,
    /// A page or layout a framework routes to.
    Route,
}

/// A file rendering components of another, between two indices of
/// [`ComponentGraph::nodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentEdge {
    pub source: usize,
    pub target: usize,
    /// Tags of the source rendering components of the target.
    pub usage_count: usize,
    /// The components rendered, by their name in the target, sorted.
    pub components: Vec<String>,
    /// Whether the target belongs to a higher layer than the source.
    pub upward: bool,
}

pub fn component_graph(resolution: &Resolution, analyses: &[FileAnalysis]) -> ComponentGraph {
    let entry_kinds: HashMap<&str, EntryPointKind> = resolution
        .entry_points
        .iter()
        .map(|entry_point| (entry_point.path.as_str(), entry_point.kind))
        .collect();
    let left_out = |path: &str| {
        matches!(
            entry_kinds.get(path),
            Some(EntryPointKind::Test | EntryPointKind::Story)
        )
    };

    let mut components: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for analysis in analyses.iter().filter(|analysis| !left_out(&analysis.path)) {
        for definition in &analysis.components {
            components
                .entry(analysis.path.as_str())
                .or_default()
                .insert(definition.name.as_str());
        }
    }
    // (source, target) → usages and the components they render.
    let mut renders: BTreeMap<(&str, &str), (usize, BTreeSet<&str>)> = BTreeMap::new();
    for usage in &resolution.component_usages {
        let ComponentTarget::Component { file, item } = &usage.target else {
            continue;
        };
        if *file == usage.source || left_out(&usage.source) || left_out(file) {
            continue;
        }
        let name = match item.as_deref() {
            // A whole module (`<svelte:component this={Module}>`), or the
            // default export: named after its file, as the target defines it.
            None | Some("default") => file_stem(file),
            Some(item) => item,
        };
        let entry = renders
            .entry((usage.source.as_str(), file.as_str()))
            .or_default();
        entry.0 += 1;
        entry.1.insert(name);
    }

    let mut names: BTreeSet<&str> = components.keys().copied().collect();
    for (source, target) in renders.keys() {
        names.insert(source);
        names.insert(target);
    }
    let nodes: Vec<ComponentNode> = names
        .iter()
        .map(|name| {
            let (layer, area) = layer_and_area(name, entry_kinds.get(name).copied());
            ComponentNode {
                name: (*name).to_owned(),
                layer,
                area,
                components: components
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(|component| (*component).to_owned())
                    .collect(),
            }
        })
        .collect();
    let index: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(position, name)| (*name, position))
        .collect();
    let edges = renders
        .into_iter()
        .map(|((source, target), (usage_count, rendered))| {
            let (source, target) = (index[source], index[target]);
            ComponentEdge {
                source,
                target,
                usage_count,
                components: rendered.into_iter().map(str::to_owned).collect(),
                upward: matches!(
                    (nodes[source].layer, nodes[target].layer),
                    (Some(from), Some(to)) if to > from
                ),
            }
        })
        .collect();
    ComponentGraph { nodes, edges }
}

/// The folder names of each layer.
const LAYER_FOLDERS: [(&str, Layer); 15] = [
    ("atoms", Layer::Atom),
    ("atom", Layer::Atom),
    ("molecules", Layer::Molecule),
    ("molecule", Layer::Molecule),
    ("organisms", Layer::Organism),
    ("organism", Layer::Organism),
    ("templates", Layer::Template),
    ("template", Layer::Template),
    ("layouts", Layer::Template),
    ("pages", Layer::Page),
    ("page", Layer::Page),
    ("screens", Layer::Page),
    ("screen", Layer::Page),
    ("views", Layer::Page),
    ("view", Layer::Page),
];

/// Folders holding a framework's routes.
const ROUTE_FOLDERS: [&str; 3] = ["routes", "app", "pages"];

fn layer_and_area(path: &str, entry_kind: Option<EntryPointKind>) -> (Option<Layer>, String) {
    let directories: Vec<&str> = path.split('/').collect();
    let directories = &directories[..directories.len() - 1];
    let up_to = |position: usize| directories[..position].join("/");
    if entry_kind == Some(EntryPointKind::Route) {
        let area = directories
            .iter()
            .rposition(|directory| ROUTE_FOLDERS.contains(directory))
            .map_or_else(|| directories.join("/"), |position| up_to(position + 1));
        return (Some(Layer::Route), area);
    }
    for (position, directory) in directories.iter().enumerate().rev() {
        if let Some((_, layer)) = LAYER_FOLDERS
            .iter()
            .find(|(folder, _)| folder.eq_ignore_ascii_case(directory))
        {
            return (Some(*layer), up_to(position));
        }
    }
    (None, directories.join("/"))
}

/// `src/lib/Card.svelte` → `Card`.
fn file_stem(path: &str) -> &str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    file_name.split('.').next().unwrap_or(file_name)
}

/// Files of `graph` nothing renders, routes aside.
#[cfg(test)]
fn unrendered(graph: &ComponentGraph) -> Vec<&str> {
    let rendered: std::collections::HashSet<usize> =
        graph.edges.iter().map(|edge| edge.target).collect();
    graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(position, node)| !rendered.contains(position) && node.layer != Some(Layer::Route))
        .map(|(_, node)| node.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;
    use crate::resolution::{ResolutionOptions, resolve_dependencies};

    fn graph(files: &[(&str, &str)]) -> ComponentGraph {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let resolution = resolve_dependencies(&analyses, &known, &ResolutionOptions::default());
        component_graph(&resolution, &analyses)
    }

    /// `(source, target, usage_count, components, upward)` of every edge.
    fn edges(graph: &ComponentGraph) -> Vec<(&str, &str, usize, Vec<&str>, bool)> {
        graph
            .edges
            .iter()
            .map(|edge| {
                (
                    graph.nodes[edge.source].name.as_str(),
                    graph.nodes[edge.target].name.as_str(),
                    edge.usage_count,
                    edge.components.iter().map(String::as_str).collect(),
                    edge.upward,
                )
            })
            .collect()
    }

    fn layers(graph: &ComponentGraph) -> Vec<(&str, Option<Layer>, &str)> {
        graph
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.layer, node.area.as_str()))
            .collect()
    }

    #[test]
    fn files_are_layered_by_their_folders() {
        // Shaped like vera: a design system and features, each with its layers.
        let graph = graph(&[
            ("svelte.config.js", ""),
            (
                "src/routes/games/+page.svelte",
                "<script>\n  import GamesScreen from '$lib/screens/GamesScreen.svelte';\n</script>\n<GamesScreen />",
            ),
            (
                "src/lib/screens/GamesScreen.svelte",
                "<script>\n  import Library from '$lib/features/library/organisms/Library.svelte';\n</script>\n<Library /><Library />",
            ),
            (
                "src/lib/features/library/organisms/Library.svelte",
                "<script>\n  import Row from '../molecules/Row.svelte';\n  import { Button } from '$lib/design-system';\n</script>\n<Row /><Button />",
            ),
            (
                "src/lib/features/library/molecules/Row.svelte",
                "<script>\n  import Button from '$lib/design-system/atoms/Button.svelte';\n</script>\n<Button /><Button />",
            ),
            (
                "src/lib/design-system/index.ts",
                "export { default as Button } from './atoms/Button.svelte';",
            ),
            ("src/lib/design-system/atoms/Button.svelte", "<button />"),
            ("src/lib/components/Logo.svelte", "<svg />"),
            ("src/lib/design-system/Atoms/Icon.svelte", "<i />"),
        ]);
        assert_eq!(
            layers(&graph),
            [
                ("src/lib/components/Logo.svelte", None, "src/lib/components"),
                (
                    "src/lib/design-system/Atoms/Icon.svelte",
                    Some(Layer::Atom),
                    "src/lib/design-system"
                ),
                (
                    "src/lib/design-system/atoms/Button.svelte",
                    Some(Layer::Atom),
                    "src/lib/design-system"
                ),
                (
                    "src/lib/features/library/molecules/Row.svelte",
                    Some(Layer::Molecule),
                    "src/lib/features/library"
                ),
                (
                    "src/lib/features/library/organisms/Library.svelte",
                    Some(Layer::Organism),
                    "src/lib/features/library"
                ),
                (
                    "src/lib/screens/GamesScreen.svelte",
                    Some(Layer::Page),
                    "src/lib"
                ),
                (
                    "src/routes/games/+page.svelte",
                    Some(Layer::Route),
                    "src/routes"
                ),
            ]
        );
        assert_eq!(
            edges(&graph),
            [
                (
                    "src/lib/features/library/molecules/Row.svelte",
                    "src/lib/design-system/atoms/Button.svelte",
                    2,
                    vec!["Button"],
                    false
                ),
                (
                    "src/lib/features/library/organisms/Library.svelte",
                    "src/lib/design-system/atoms/Button.svelte",
                    1,
                    vec!["Button"],
                    false
                ),
                (
                    "src/lib/features/library/organisms/Library.svelte",
                    "src/lib/features/library/molecules/Row.svelte",
                    1,
                    vec!["Row"],
                    false
                ),
                (
                    "src/lib/screens/GamesScreen.svelte",
                    "src/lib/features/library/organisms/Library.svelte",
                    2,
                    vec!["Library"],
                    false
                ),
                (
                    "src/routes/games/+page.svelte",
                    "src/lib/screens/GamesScreen.svelte",
                    1,
                    vec!["GamesScreen"],
                    false
                ),
            ]
        );
        assert_eq!(
            unrendered(&graph),
            [
                "src/lib/components/Logo.svelte",
                "src/lib/design-system/Atoms/Icon.svelte"
            ]
        );
    }

    #[test]
    fn rendering_a_higher_layer_is_flagged() {
        let graph = graph(&[
            (
                "src/atoms/Chip.tsx",
                "import { Card } from '../molecules/Card';\nimport { Logo } from '../Logo';\nexport function Chip() {\n  return <Card><Logo /></Card>;\n}",
            ),
            (
                "src/molecules/Card.tsx",
                "import { Chip } from '../atoms/Chip';\nexport const Card = () => <Chip />;",
            ),
            ("src/Logo.tsx", "export const Logo = () => <svg />;"),
        ]);
        assert_eq!(
            edges(&graph),
            [
                ("src/atoms/Chip.tsx", "src/Logo.tsx", 1, vec!["Logo"], false),
                (
                    "src/atoms/Chip.tsx",
                    "src/molecules/Card.tsx",
                    1,
                    vec!["Card"],
                    true
                ),
                (
                    "src/molecules/Card.tsx",
                    "src/atoms/Chip.tsx",
                    1,
                    vec!["Chip"],
                    false
                ),
            ]
        );
        assert_eq!(graph.nodes[0].components, ["Logo"]);
    }

    #[test]
    fn tests_stories_and_external_components_are_left_out() {
        let graph = graph(&[
            (
                "src/atoms/Button.tsx",
                "import { Slot } from '@radix-ui/react-slot';\nexport const Button = () => <Slot><Button /></Slot>;",
            ),
            (
                "src/atoms/Button.stories.tsx",
                "import { Button } from './Button';\nexport const Primary = () => <Button />;",
            ),
            (
                "src/atoms/Button.test.tsx",
                "import { Button } from './Button';\nrender(<Button />);",
            ),
        ]);
        assert_eq!(
            layers(&graph),
            [("src/atoms/Button.tsx", Some(Layer::Atom), "src")]
        );
        assert!(graph.edges.is_empty());
    }

    #[test]
    fn next_routes_take_the_app_folder_as_their_area() {
        let graph = graph(&[
            ("next.config.js", ""),
            (
                "app/(shop)/cart/page.tsx",
                "import { CartView } from '../../../views/CartView';\nexport default function Page() {\n  return <CartView />;\n}",
            ),
            (
                "views/CartView.tsx",
                "export const CartView = () => <main />;",
            ),
        ]);
        assert_eq!(
            layers(&graph),
            [
                ("app/(shop)/cart/page.tsx", Some(Layer::Route), "app"),
                ("views/CartView.tsx", Some(Layer::Page), ""),
            ]
        );
        assert_eq!(
            edges(&graph),
            [(
                "app/(shop)/cart/page.tsx",
                "views/CartView.tsx",
                1,
                vec!["CartView"],
                false
            )]
        );
    }
}
