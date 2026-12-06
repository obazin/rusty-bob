//! Resolution of imports and type usages to the files that define them.
//!
//! Every rule here is a heuristic over file paths and declarations, plus the
//! build configuration the caller passes in [`ResolutionOptions`]:
//! JavaScript/TypeScript path aliases and packages, and Cargo packages. No
//! other build configuration (`sys.path`, Maven source sets) is read. What cannot be matched to a file in the analysed tree is reported
//! as external (a package outside it) or unresolved (it looks local but no
//! file matches), never guessed.

mod aliases;
mod cargo;
mod components;
mod html;
mod java;
mod javascript;
mod node_package;
mod python;
mod re_exports;
mod routing;
mod rust;

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;

use crate::analysis::{FileAnalysis, ImportPath, Language, TypeUsage};
use crate::dependency::{Dependency, DependencyKind};

pub use aliases::{
    PathAliases, PathMapping, TypeScriptConfig, TypeScriptConfigError, parse_typescript_config,
    path_aliases,
};
pub use cargo::{CargoManifestError, CargoPackage, parse_cargo_manifest};
pub use components::{ComponentTarget, RenderedComponent};
pub use node_package::{NodePackage, PackageJsonError, parse_package_json};
pub use routing::{EntryPoint, EntryPointKind};

/// Configuration that file layout alone cannot reveal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolutionOptions {
    /// JavaScript/TypeScript path aliases, e.g. from [`path_aliases`]. SvelteKit's
    /// `$lib` is added for any directory holding a `svelte.config.*`, and
    /// Docusaurus's `@site` for any holding a `docusaurus.config.*`, unless
    /// that directory's configuration maps them already.
    pub path_aliases: Vec<PathAliases>,
    /// JavaScript/TypeScript packages of the tree, e.g. from
    /// [`parse_package_json`], so a bare specifier naming one resolves to its
    /// files. Path aliases take precedence.
    pub node_packages: Vec<NodePackage>,
    /// Rust packages, e.g. from [`parse_cargo_manifest`], so crates are found by
    /// their real name. Without them, a crate is named after its directory.
    pub cargo_packages: Vec<CargoPackage>,
}

/// File-to-file dependencies of a source tree, plus what stayed outside it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Resolution {
    /// Both ends are file paths. Self-references are dropped and each
    /// `(source, target, kind)` appears once.
    pub dependencies: Vec<Dependency>,
    pub external_imports: Vec<ExternalImport>,
    pub unresolved_imports: Vec<UnresolvedImport>,
    /// Every component rendered in the tree, in file order, and what it is.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub component_usages: Vec<RenderedComponent>,
    /// Files that run without being imported: routes, tests, configuration,
    /// scripts, package and crate entry points. Sorted by path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entry_points: Vec<EntryPoint>,
    /// Dependencies a framework makes by convention, without an import (a
    /// page on its layout). Kept apart from `dependencies` so that rankings
    /// reflect the code: every page would otherwise lean on the root layout.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub framework_dependencies: Vec<Dependency>,
}

/// An import of a package outside the analysed tree: standard library,
/// third-party dependency, or a module the tree does not contain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalImport {
    pub source: String,
    /// Top-level package: `fastapi`, `std`, `@scope/name`, `java.util`.
    pub package: String,
    pub text: String,
    pub kind: DependencyKind,
}

/// An import that refers to the tree itself (relative, `crate::`, an ambiguous
/// local module…) but matches no file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnresolvedImport {
    pub source: String,
    pub text: String,
    pub kind: DependencyKind,
}

/// What one import path resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathResolution {
    Files(Vec<String>),
    External(String),
    Unresolved,
}

/// Resolves the imports and type usages of `analyses` to files.
///
/// `known_paths` lists every file of the tree, analysed or not (a JavaScript
/// import of `./styles.css` resolves to that file); the analysed paths are
/// always included. All paths are relative with `/` separators.
pub fn resolve_dependencies(
    analyses: &[FileAnalysis],
    known_paths: &[String],
    options: &ResolutionOptions,
) -> Resolution {
    let known: HashSet<&str> = known_paths
        .iter()
        .map(String::as_str)
        .chain(analyses.iter().map(|analysis| analysis.path.as_str()))
        .collect();
    let python = python::PythonResolver::new(&known);
    let java = java::JavaResolver::new(analyses);
    let path_aliases = aliases::with_framework_defaults(&options.path_aliases, &known);
    let javascript =
        javascript::JavaScriptResolver::new(&known, &path_aliases, &options.node_packages);
    let rust = rust::RustResolver::new(&known, analyses, &options.cargo_packages);
    let html = html::HtmlResolver::new(&known);

    let resolve_path = |analysis: &FileAnalysis, kind: DependencyKind, path: &ImportPath| {
        match analysis.language {
            Language::Python => python.resolve_with_item(analysis, path),
            Language::Java => (java.resolve(path), None),
            // A path a configuration file names may be an output, or
            // a file the tool creates: missing, it is no error.
            Language::JavaScript | Language::TypeScript if kind == DependencyKind::Reference => {
                match javascript.resolve_with_item(analysis, path) {
                    (PathResolution::Unresolved, item) => (PathResolution::Files(Vec::new()), item),
                    resolved => resolved,
                }
            }
            Language::JavaScript | Language::TypeScript | Language::Tsx | Language::Svelte => {
                javascript.resolve_with_item(analysis, path)
            }
            // Inline scripts import like JavaScript files.
            Language::Html if kind == DependencyKind::Reference => {
                (html.resolve(analysis, path), None)
            }
            Language::Html => javascript.resolve_with_item(analysis, path),
            Language::Rust => rust.resolve_with_item(analysis, path),
        }
    };
    let follower = re_exports::ReExportFollower::new(analyses, &resolve_path);
    // Moves a target through re-exports to the file defining `item`.
    let follow = |target: String, item: Option<&str>| match item {
        Some(item) => {
            let followed = follower.follow(&target, item);
            (followed.target, followed.via)
        }
        None => (target, Vec::new()),
    };
    let resolve_type = |analysis: &FileAnalysis, usage: &TypeUsage| match analysis.language {
        Language::Java => java.resolve_type_usage(analysis, usage),
        Language::Rust => rust.resolve_type_usage(analysis, usage),
        Language::Python
        | Language::JavaScript
        | Language::TypeScript
        | Language::Tsx
        | Language::Svelte
        | Language::Html => None,
    };

    let mut resolution = Resolution::default();
    let mut seen: HashSet<(String, String, DependencyKind)> = HashSet::new();
    let mut add_dependency =
        |resolution: &mut Resolution, source: &str, (target, via): (String, Vec<String>), kind| {
            if target != source && seen.insert((source.to_owned(), target.clone(), kind)) {
                resolution.dependencies.push(Dependency {
                    via,
                    ..Dependency::new(source, target, kind)
                });
            }
        };

    for analysis in analyses {
        for import in &analysis.imports {
            let mut packages = BTreeSet::new();
            let mut unresolved = false;
            for path in &import.paths {
                match resolve_path(analysis, import.kind, path) {
                    (PathResolution::Files(targets), item) => {
                        for target in targets {
                            let followed = follow(target, item.as_deref());
                            add_dependency(&mut resolution, &analysis.path, followed, import.kind);
                        }
                    }
                    (PathResolution::External(package), _) => {
                        packages.insert(package);
                    }
                    (PathResolution::Unresolved, _) => unresolved = true,
                }
            }
            for package in packages {
                resolution.external_imports.push(ExternalImport {
                    source: analysis.path.clone(),
                    package,
                    text: import.text.clone(),
                    kind: import.kind,
                });
            }
            if unresolved {
                resolution.unresolved_imports.push(UnresolvedImport {
                    source: analysis.path.clone(),
                    text: import.text.clone(),
                    kind: import.kind,
                });
            }
        }
        for usage in &analysis.type_usages {
            if let Some(target) = resolve_type(analysis, usage) {
                let followed = follow(target, usage.used_type.last().map(String::as_str));
                add_dependency(
                    &mut resolution,
                    &analysis.path,
                    followed,
                    DependencyKind::TypeUsage,
                );
            }
        }
    }
    resolution.component_usages =
        components::resolve_component_usages(analyses, &resolve_path, &follower);
    let conventions = routing::conventions(
        analyses,
        &known,
        &options.node_packages,
        &options.cargo_packages,
    );
    resolution.entry_points = conventions.entry_points;
    resolution.framework_dependencies = conventions.framework_dependencies;
    resolution
}

/// `a/b/c.py` → `a/b`; `c.py` → the root, `""`.
pub(crate) fn parent_directory(path: &str) -> &str {
    path.rfind('/').map_or("", |index| &path[..index])
}

/// `directory` joined with `segments`, `/`-separated; the root is `""`.
pub(crate) fn join<'a>(directory: &str, segments: impl IntoIterator<Item = &'a str>) -> String {
    let mut joined = directory.to_owned();
    for segment in segments {
        if !joined.is_empty() {
            joined.push('/');
        }
        joined.push_str(segment);
    }
    joined
}

/// Resolves `.` and `..` segments; `None` if the path climbs above the root.
pub(crate) fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Whether `directory` (`""` for the tree root) contains `path`.
fn encloses(directory: &str, path: &str) -> bool {
    directory.is_empty()
        || path
            .strip_prefix(directory)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The directory a relative import starts from: level 1 is the importing
/// file's directory, each further level one parent up. `None` above the root.
fn relative_base(file: &str, relative_level: usize) -> Option<&str> {
    let mut directory = parent_directory(file);
    for _ in 1..relative_level {
        if directory.is_empty() {
            return None;
        }
        directory = parent_directory(directory);
    }
    Some(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::analyze_file;

    /// Resolves a small tree given as `(path, source code)` pairs.
    fn resolve_tree(files: &[(&str, &str)]) -> Vec<(String, String, Vec<String>)> {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        resolve_dependencies(&analyses, &known, &ResolutionOptions::default())
            .dependencies
            .into_iter()
            .map(|dependency| (dependency.source, dependency.target, dependency.via))
            .collect()
    }

    fn edge(source: &str, target: &str, via: &[&str]) -> (String, String, Vec<String>) {
        (
            source.to_owned(),
            target.to_owned(),
            via.iter().map(|file| (*file).to_owned()).collect(),
        )
    }

    #[test]
    fn typescript_barrels_are_followed_to_the_defining_file() {
        let dependencies = resolve_tree(&[
            (
                "src/app.ts",
                "import { Button, Card, theme } from './ui';\nimport * as everything from './ui';\nimport Logo from './ui/logo';",
            ),
            (
                "src/ui/index.ts",
                "export { default as Button } from './button';\nexport * from './cards';\nexport const theme = 'dark';",
            ),
            ("src/ui/button.ts", "export default function Button() {}"),
            ("src/ui/cards/index.ts", "export { Card } from './card';"),
            ("src/ui/cards/card.ts", "export class Card {}"),
            ("src/ui/logo.ts", "export default 'logo';"),
        ]);
        assert_eq!(
            dependencies,
            [
                edge("src/app.ts", "src/ui/button.ts", &["src/ui/index.ts"]),
                edge(
                    "src/app.ts",
                    "src/ui/cards/card.ts",
                    &["src/ui/index.ts", "src/ui/cards/index.ts"]
                ),
                // Declared by the barrel itself, or imported as a whole: the barrel is the target.
                edge("src/app.ts", "src/ui/index.ts", &[]),
                edge("src/app.ts", "src/ui/logo.ts", &[]),
                edge("src/ui/index.ts", "src/ui/button.ts", &[]),
                edge("src/ui/index.ts", "src/ui/cards/index.ts", &[]),
                edge("src/ui/cards/index.ts", "src/ui/cards/card.ts", &[]),
            ]
        );
    }

    #[test]
    fn dynamic_imports_resolve_and_follow_barrels() {
        let resolution = {
            let files = [
                (
                    "src/app.tsx",
                    "const Page = lazy(() => import('./pages/Settings'));\nconst { parse } = await import('./util');\nimport(`./locale/${language}.json`);",
                ),
                (
                    "src/pages/Settings.tsx",
                    "export default function Settings() {}",
                ),
                ("src/util/index.ts", "export * from './parse';"),
                ("src/util/parse.ts", "export function parse() {}"),
            ];
            let analyses: Vec<FileAnalysis> = files
                .iter()
                .map(|(path, source_code)| {
                    let language =
                        Language::from_path(std::path::Path::new(path)).expect("supported");
                    analyze_file(language, source_code.as_bytes(), path)
                })
                .collect();
            let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
            resolve_dependencies(&analyses, &known, &ResolutionOptions::default())
        };
        let dependencies: Vec<(&str, &str, DependencyKind, Vec<String>)> = resolution
            .dependencies
            .iter()
            .map(|dependency| {
                (
                    dependency.source.as_str(),
                    dependency.target.as_str(),
                    dependency.kind,
                    dependency.via.clone(),
                )
            })
            .collect();
        assert_eq!(
            dependencies,
            [
                (
                    "src/app.tsx",
                    "src/pages/Settings.tsx",
                    DependencyKind::DynamicImport,
                    vec![]
                ),
                (
                    "src/app.tsx",
                    "src/util/parse.ts",
                    DependencyKind::DynamicImport,
                    vec!["src/util/index.ts".to_owned()]
                ),
                (
                    "src/util/index.ts",
                    "src/util/parse.ts",
                    DependencyKind::ReExport,
                    vec![]
                ),
            ]
        );
        // `import(`./locale/${language}.json`)` names no static module.
        assert!(resolution.unresolved_imports.is_empty());
    }

    #[test]
    fn namespaces_are_followed_through_barrels() {
        let dependencies = resolve_tree(&[
            ("src/app.ts", "import { Geometry, Units } from './shapes';"),
            (
                "src/shapes/index.ts",
                "export * from './geometry';\nexport * from './units';",
            ),
            ("src/shapes/geometry.ts", "export namespace Geometry { }"),
            (
                "src/shapes/units.d.ts",
                "export declare namespace Units { }",
            ),
        ]);
        assert_eq!(
            dependencies,
            [
                edge(
                    "src/app.ts",
                    "src/shapes/geometry.ts",
                    &["src/shapes/index.ts"]
                ),
                edge(
                    "src/app.ts",
                    "src/shapes/units.d.ts",
                    &["src/shapes/index.ts"]
                ),
                edge("src/shapes/index.ts", "src/shapes/geometry.ts", &[]),
                edge("src/shapes/index.ts", "src/shapes/units.d.ts", &[]),
            ]
        );
    }

    #[test]
    fn svelte_and_react_components_are_analysed_and_followed() {
        let dependencies = resolve_tree(&[
            (
                "src/routes/+page.svelte",
                "<script lang=\"ts\">\n  import { Button } from '../lib';\n  import Chart from '../lib/Chart.jsx';\n</script>\n<Button />",
            ),
            (
                "src/lib/index.ts",
                "export { default as Button } from './Button.svelte';",
            ),
            (
                "src/lib/Button.svelte",
                "<script>\n  import { tone } from './theme';\n</script>\n<button class={tone}></button>",
            ),
            ("src/lib/theme.ts", "export const tone = 'dark';"),
            (
                "src/lib/Chart.jsx",
                "import { Axis } from './Axis';\nexport default () => <Axis />;",
            ),
            ("src/lib/Axis.tsx", "export const Axis = () => <g />;"),
        ]);
        assert_eq!(
            dependencies,
            [
                edge(
                    "src/routes/+page.svelte",
                    "src/lib/Button.svelte",
                    &["src/lib/index.ts"]
                ),
                edge("src/routes/+page.svelte", "src/lib/Chart.jsx", &[]),
                edge("src/lib/index.ts", "src/lib/Button.svelte", &[]),
                edge("src/lib/Button.svelte", "src/lib/theme.ts", &[]),
                edge("src/lib/Chart.jsx", "src/lib/Axis.tsx", &[]),
            ]
        );
    }

    #[test]
    fn barrels_exporting_imported_bindings_are_followed() {
        // Shaped like shadcn-svelte's generated `index.ts`.
        let dependencies = resolve_tree(&[
            (
                "src/routes/+page.svelte",
                "<script>\n  import * as Card from '../lib/card';\n  import { CardTitle } from '../lib/card';\n</script>\n<Card.Root><CardTitle /></Card.Root>",
            ),
            (
                "src/lib/card/index.ts",
                "import Root from './card.svelte';\nimport Title from './card-title.svelte';\nexport { Root, Title, Root as Card, Title as CardTitle };",
            ),
            ("src/lib/card/card.svelte", "<div><slot /></div>"),
            ("src/lib/card/card-title.svelte", "<h3><slot /></h3>"),
        ]);
        assert_eq!(
            dependencies,
            [
                edge("src/routes/+page.svelte", "src/lib/card/index.ts", &[]),
                edge(
                    "src/routes/+page.svelte",
                    "src/lib/card/card-title.svelte",
                    &["src/lib/card/index.ts"]
                ),
                // Imported, then re-exported: one edge of each kind.
                edge("src/lib/card/index.ts", "src/lib/card/card.svelte", &[]),
                edge(
                    "src/lib/card/index.ts",
                    "src/lib/card/card-title.svelte",
                    &[]
                ),
                edge("src/lib/card/index.ts", "src/lib/card/card.svelte", &[]),
                edge(
                    "src/lib/card/index.ts",
                    "src/lib/card/card-title.svelte",
                    &[]
                ),
            ]
        );
    }

    #[test]
    fn module_and_commonjs_files_are_analysed() {
        let dependencies = resolve_tree(&[
            (
                "src/main.mts",
                "import { parse } from './parse.mjs';\nimport { load } from './load.cjs';",
            ),
            ("src/parse.mts", "export function parse() {}"),
            (
                "src/load.cts",
                "import config = require('./config.cjs');\nexport function load() {}",
            ),
            (
                "src/config.cjs",
                "module.exports = require('./defaults.mjs');",
            ),
            ("src/defaults.mjs", "export default {};"),
        ]);
        assert_eq!(
            dependencies,
            [
                // `./x.mjs` means `./x.mts` in TypeScript, `./x.cjs` means `./x.cts`.
                edge("src/main.mts", "src/parse.mts", &[]),
                edge("src/main.mts", "src/load.cts", &[]),
                edge("src/load.cts", "src/config.cjs", &[]),
                edge("src/config.cjs", "src/defaults.mjs", &[]),
            ]
        );
    }

    #[test]
    fn rust_pub_use_is_followed() {
        let dependencies = resolve_tree(&[
            (
                "core/src/lib.rs",
                "mod ptp;\nmod usb;\npub use ptp::Reader;\npub use usb::*;\npub fn version() {}",
            ),
            ("core/src/ptp.rs", "pub struct Reader;"),
            ("core/src/usb.rs", "pub struct Transport;"),
            (
                "cli/src/main.rs",
                "use core::{Reader, Transport, version};\nstruct App { reader: core::Reader }",
            ),
        ]);
        assert_eq!(
            dependencies,
            [
                // `mod ptp;`, `mod usb;`, then the two `pub use`.
                edge("core/src/lib.rs", "core/src/ptp.rs", &[]),
                edge("core/src/lib.rs", "core/src/usb.rs", &[]),
                edge("core/src/lib.rs", "core/src/ptp.rs", &[]),
                edge("core/src/lib.rs", "core/src/usb.rs", &[]),
                edge("cli/src/main.rs", "core/src/ptp.rs", &["core/src/lib.rs"]),
                edge("cli/src/main.rs", "core/src/usb.rs", &["core/src/lib.rs"]),
                edge("cli/src/main.rs", "core/src/lib.rs", &[]),
                // The type usage `core::Reader` is followed the same way.
                edge("cli/src/main.rs", "core/src/ptp.rs", &["core/src/lib.rs"]),
            ]
        );
    }

    #[test]
    fn python_package_imports_are_followed() {
        let dependencies = resolve_tree(&[
            (
                "app.py",
                "from domain.lang import InternalDependency, parse_project\nfrom domain.lang import java",
            ),
            (
                "domain/lang/__init__.py",
                "from .base import InternalDependency\nfrom . import java\nfrom .helpers import *\n",
            ),
            (
                "domain/lang/base.py",
                "class InternalDependency:\n    pass\n",
            ),
            ("domain/lang/java.py", "X = 1\n"),
            ("domain/lang/helpers.py", "def parse_project():\n    pass\n"),
        ]);
        assert_eq!(
            dependencies,
            [
                edge(
                    "app.py",
                    "domain/lang/base.py",
                    &["domain/lang/__init__.py"]
                ),
                edge(
                    "app.py",
                    "domain/lang/helpers.py",
                    &["domain/lang/__init__.py"]
                ),
                edge("app.py", "domain/lang/java.py", &[]),
                edge("domain/lang/__init__.py", "domain/lang/base.py", &[]),
                edge("domain/lang/__init__.py", "domain/lang/java.py", &[]),
                edge("domain/lang/__init__.py", "domain/lang/helpers.py", &[]),
            ]
        );
    }

    #[test]
    fn re_export_cycles_terminate() {
        let dependencies = resolve_tree(&[
            ("a.ts", "export { X } from './b';\nimport { Y } from './b';"),
            ("b.ts", "export { X, Y } from './a';"),
        ]);
        assert!(
            dependencies
                .iter()
                .all(|(source, target, _)| source != target)
        );
    }

    #[test]
    fn path_helpers() {
        assert_eq!(parent_directory("a/b/c.py"), "a/b");
        assert_eq!(parent_directory("c.py"), "");
        assert_eq!(join("", ["a", "b"]), "a/b");
        assert_eq!(join("x", ["a"]), "x/a");
        assert_eq!(join("x", []), "x");
        assert_eq!(relative_base("a/b/c.py", 1), Some("a/b"));
        assert_eq!(relative_base("a/b/c.py", 3), Some(""));
        assert_eq!(relative_base("a/b/c.py", 4), None);
    }
}
