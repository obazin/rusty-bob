//! What runs without being imported: files a framework loads by their place
//! (routes, layouts, hooks), and the usual entry points of programs (pages,
//! tests, configuration, scripts, package and crate entry points). Also the
//! dependencies frameworks make by convention, which no import states: a
//! SvelteKit or Next.js page is rendered inside its layout, a React Router
//! route inside the root.
//!
//! Frameworks are recognised by their configuration file, and their
//! conventions apply to the directory holding it:
//!
//! - SvelteKit: `svelte.config.*` beside `src/routes/` or `src/app.html`
//!   (a plain Vite app may have the configuration too);
//! - Next.js: `next.config.*`, with the `app/` and `pages/` routers, in
//!   `src/` or not;
//! - React Router and Remix: `react-router.config.*` or `remix.config.*`;
//! - Docusaurus: `docusaurus.config.*`.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::javascript::candidates;
use super::{CargoPackage, NodePackage, join, parent_directory};
use crate::analysis::{FileAnalysis, Language};
use crate::dependency::{Dependency, DependencyKind};

/// A file that runs without being imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryPoint {
    pub path: String,
    pub kind: EntryPointKind,
}

/// Why a file is an entry point. When several reasons apply, the first in
/// this order is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryPointKind {
    /// A page, layout, endpoint or load file a framework routes to by its place.
    Route,
    /// A file a framework loads by its name: hooks, middleware, the page
    /// shell, theme components, a service worker the browser registers.
    Framework,
    /// An HTML page, or a file served as is from a `public/` or `static/`
    /// folder: a browser opens it.
    Page,
    Test,
    /// A Storybook story.
    Story,
    /// Configuration a tool loads: `*.config.*`, `.eslintrc.*`, `setup.py`.
    Configuration,
    /// TypeScript declarations (`*.d.ts`), which the compiler loads.
    TypeDeclaration,
    /// The root of a Rust crate: library, binary, example, test, bench, build script.
    Crate,
    /// What a package exposes or starts from: the files its `package.json`
    /// name leads to, its `src/main` or `src/index`, a SvelteKit library's
    /// `src/lib/index`, a Python package's `__init__.py` or `__main__.py`.
    Package,
    /// A program: run by a `package.json` script, executable (`#!`, Python's
    /// `__main__` guard), or under `scripts/`, `bin/` or `tools/`; a bundle
    /// entry of Vite Ruby (`entrypoints/`) or Webpacker (`packs/`).
    Script,
}

pub(super) struct Conventions {
    /// Sorted by path.
    pub(super) entry_points: Vec<EntryPoint>,
    pub(super) framework_dependencies: Vec<Dependency>,
}

/// Files a router may route to.
const SCRIPT_EXTENSIONS: [&str; 5] = ["js", "jsx", "ts", "tsx", "mdx"];
/// Modules without markup: hooks, `load` files, middleware.
const MODULE_EXTENSIONS: [&str; 4] = ["ts", "js", "mts", "mjs"];
/// Modules that may render: React Router's root, Next.js's `_app`.
const COMPONENT_EXTENSIONS: [&str; 4] = ["tsx", "jsx", "ts", "js"];

pub(super) fn conventions(
    analyses: &[FileAnalysis],
    known: &HashSet<&str>,
    node_packages: &[NodePackage],
    cargo_packages: &[CargoPackage],
) -> Conventions {
    let mut found = Found {
        known,
        entry_points: BTreeMap::new(),
        framework_dependencies: Vec::new(),
    };
    let mut known_paths: Vec<&str> = known.iter().copied().collect();
    known_paths.sort_unstable();
    for directory in configured_directories(&known_paths, "svelte.config.") {
        let routes = join(directory, ["src/routes"]);
        if has_files_under(&known_paths, &routes)
            || known.contains(join(directory, ["src/app.html"]).as_str())
        {
            found.sveltekit(directory, &routes, &known_paths);
        }
    }
    for directory in configured_directories(&known_paths, "next.config.") {
        found.next(directory, &known_paths);
    }
    for directory in configured_directories(&known_paths, "react-router.config.")
        .chain(configured_directories(&known_paths, "remix.config."))
    {
        found.react_router(directory, &known_paths);
    }
    for directory in configured_directories(&known_paths, "docusaurus.config.") {
        found.docusaurus(directory, &known_paths);
    }
    for analysis in analyses {
        if let Some(kind) = general_kind(analysis) {
            found.entry(&analysis.path, kind);
        }
    }
    for package in node_packages {
        for mapping in &package.entry_points {
            // Every condition (`types`, `svelte`, `default`…) is a way in;
            // `"./*": "./src/*.js"` opens every file it matches.
            let files: Vec<String> = mapping
                .targets
                .iter()
                .flat_map(|target| match target.split_once('*') {
                    None => found.find_module(target).into_iter().collect(),
                    // Without `exports`, `name/*` reaches every file of the
                    // package: that tells nothing of what others use.
                    Some((prefix, _)) if prefix == join(&package.directory, [""]) => Vec::new(),
                    Some((prefix, suffix)) => found.find_matching(&known_paths, prefix, suffix),
                })
                .collect();
            for file in files {
                found.entry(&file, EntryPointKind::Package);
            }
        }
        // Where bundlers start by default: Vite's and Rollup's templates,
        // webpack's `./src/index`.
        for stem in ["src/main", "src/index"] {
            if let Some(file) = found.find_named(&package.directory, stem, &COMPONENT_EXTENSIONS) {
                found.entry(&file, EntryPointKind::Package);
            }
        }
        for script in &package.scripts {
            if let Some(file) = found.find_module(script) {
                found.entry(&file, EntryPointKind::Script);
            }
        }
    }
    for package in cargo_packages {
        for root in package.library_root.iter().chain(&package.crate_roots) {
            if known.contains(root.as_str()) {
                found.entry(root, EntryPointKind::Crate);
            }
        }
    }
    Conventions {
        entry_points: found
            .entry_points
            .into_iter()
            .map(|(path, kind)| EntryPoint { path, kind })
            .collect(),
        framework_dependencies: found.framework_dependencies,
    }
}

struct Found<'a> {
    known: &'a HashSet<&'a str>,
    entry_points: BTreeMap<String, EntryPointKind>,
    framework_dependencies: Vec<Dependency>,
}

impl Found<'_> {
    /// Records an entry point, unless the file already is one.
    fn entry(&mut self, path: &str, kind: EntryPointKind) {
        self.entry_points.entry(path.to_owned()).or_insert(kind);
    }

    fn depend(&mut self, source: &str, target: &str) {
        if source != target {
            self.framework_dependencies.push(Dependency::new(
                source,
                target,
                DependencyKind::Framework,
            ));
        }
    }

    /// The file a module path names, looked up like a relative import.
    fn find_module(&self, target: &str) -> Option<String> {
        candidates(target)
            .into_iter()
            .find(|candidate| self.known.contains(candidate.as_str()))
    }

    /// Known files a wildcard target `prefix*suffix` leads to, looked up
    /// like a relative import: `src/*.js` matches `src/shape.ts`.
    fn find_matching(&self, known_paths: &[&str], prefix: &str, suffix: &str) -> Vec<String> {
        known_paths
            .iter()
            .filter_map(|path| {
                let rest = path.strip_prefix(prefix)?;
                let stem = rest.rsplit_once('.').map_or(rest, |(stem, _)| stem);
                let directory = rest.rsplit_once("/index.").map(|(directory, _)| directory);
                [Some(rest), Some(stem), directory]
                    .into_iter()
                    .flatten()
                    .any(|capture| {
                        self.find_module(&format!("{prefix}{capture}{suffix}"))
                            .as_deref()
                            == Some(*path)
                    })
                    .then(|| (*path).to_owned())
            })
            .collect()
    }

    /// The first known file of `directory` named `stem.<extension>`.
    fn find_named(&self, directory: &str, stem: &str, extensions: &[&str]) -> Option<String> {
        extensions
            .iter()
            .map(|extension| join(directory, [format!("{stem}.{extension}").as_str()]))
            .find(|candidate| self.known.contains(candidate.as_str()))
    }

    fn sveltekit(&mut self, directory: &str, routes: &str, known_paths: &[&str]) {
        let source = join(directory, ["src"]);
        for stem in [
            "hooks",
            "hooks.server",
            "hooks.client",
            "service-worker",
            "service-worker/index",
        ] {
            if let Some(file) = self.find_named(&source, stem, &MODULE_EXTENSIONS) {
                self.entry(&file, EntryPointKind::Framework);
            }
        }
        // The library `svelte-package` builds.
        if let Some(file) = self.find_named(&join(&source, ["lib"]), "index", &MODULE_EXTENSIONS) {
            self.entry(&file, EntryPointKind::Package);
        }
        let shell = join(&source, ["app.html"]);
        if self.known.contains(shell.as_str()) {
            self.entry(&shell, EntryPointKind::Framework);
        }
        for path in files_under(known_paths, &join(&source, ["params"])) {
            self.entry(path, EntryPointKind::Framework);
        }
        let route_files: Vec<(&str, SvelteKitFile)> = files_under(known_paths, routes)
            .filter_map(|path| Some((path, SvelteKitFile::parse(path)?)))
            .collect();
        for (path, _) in &route_files {
            self.entry(path, EntryPointKind::Route);
        }
        let layout_in = |directory: &str| -> Option<&str> {
            route_files
                .iter()
                .find(|(path, file)| {
                    file.base == "layout" && file.component && parent_directory(path) == directory
                })
                .map(|(path, _)| *path)
        };
        for (path, file) in route_files.iter().filter(|(_, file)| file.component) {
            let here = parent_directory(path);
            if matches!(file.base, "page" | "layout") {
                for load in [file.base.to_owned(), format!("{}.server", file.base)] {
                    if let Some(load_file) =
                        self.find_named(here, &format!("+{load}"), &MODULE_EXTENSIONS)
                    {
                        self.depend(path, &load_file);
                    }
                }
            }
            let start = match file.base {
                "page" | "error" => Some(here),
                // A layout sits in its parent's layout.
                "layout" if here != routes => Some(parent_directory(here)),
                _ => None,
            };
            let Some(start) = start else {
                continue;
            };
            let layout = ancestors(start, routes).find_map(|directory| match &file.reset {
                None => layout_in(directory),
                // `+page@.svelte`: the root layout.
                Some(segment) if segment.is_empty() => (directory == routes)
                    .then(|| layout_in(directory))
                    .flatten(),
                // `+page@(app).svelte`: the layout of the enclosing `(app)`.
                Some(segment) => (directory.rsplit('/').next() == Some(segment.as_str()))
                    .then(|| layout_in(directory))
                    .flatten(),
            });
            if let Some(layout) = layout {
                self.depend(path, layout);
            }
        }
    }

    fn next(&mut self, directory: &str, known_paths: &[&str]) {
        for stem in [
            "middleware",
            "instrumentation",
            "src/middleware",
            "src/instrumentation",
        ] {
            if let Some(file) = self.find_named(directory, stem, &MODULE_EXTENSIONS) {
                self.entry(&file, EntryPointKind::Framework);
            }
        }
        for root in ["app", "src/app"].map(|root| join(directory, [root])) {
            let route_files: Vec<(&str, &str)> = files_under(known_paths, &root)
                .filter_map(|path| {
                    let (stem, extension) = stem_and_extension(path);
                    let routed = matches!(
                        stem,
                        "page"
                            | "layout"
                            | "template"
                            | "loading"
                            | "error"
                            | "global-error"
                            | "not-found"
                            | "default"
                            | "route"
                    ) && SCRIPT_EXTENSIONS.contains(&extension)
                        || matches!(
                            stem,
                            "sitemap"
                                | "robots"
                                | "manifest"
                                | "icon"
                                | "apple-icon"
                                | "opengraph-image"
                                | "twitter-image"
                        );
                    routed.then_some((path, stem))
                })
                .collect();
            for (path, _) in &route_files {
                self.entry(path, EntryPointKind::Route);
            }
            let layout_in = |directory: &str| -> Option<&str> {
                route_files
                    .iter()
                    .find(|(path, stem)| *stem == "layout" && parent_directory(path) == directory)
                    .map(|(path, _)| *path)
            };
            for (path, stem) in &route_files {
                let here = parent_directory(path);
                let start = match *stem {
                    "page" | "template" | "loading" | "error" | "not-found" | "default" => here,
                    "layout" if here != root => parent_directory(here),
                    _ => continue,
                };
                if let Some(layout) = ancestors(start, &root).find_map(layout_in) {
                    self.depend(path, layout);
                }
            }
        }
        for root in ["pages", "src/pages"].map(|root| join(directory, [root])) {
            let pages: Vec<&str> = files_under(known_paths, &root)
                .filter(|path| SCRIPT_EXTENSIONS.contains(&stem_and_extension(path).1))
                .collect();
            let shells: Vec<String> = ["_app", "_document"]
                .iter()
                .filter_map(|stem| self.find_named(&root, stem, &COMPONENT_EXTENSIONS))
                .collect();
            for page in pages {
                self.entry(page, EntryPointKind::Route);
                if !stem_and_extension(page).0.starts_with('_') {
                    for shell in &shells {
                        self.depend(page, shell);
                    }
                }
            }
        }
    }

    fn docusaurus(&mut self, directory: &str, known_paths: &[&str]) {
        for page in files_under(known_paths, &join(directory, ["src/pages"]))
            .filter(|path| SCRIPT_EXTENSIONS.contains(&stem_and_extension(path).1))
        {
            self.entry(page, EntryPointKind::Route);
        }
        for component in files_under(known_paths, &join(directory, ["src/theme"])) {
            self.entry(component, EntryPointKind::Framework);
        }
        if let Some(sidebars) = self.find_named(directory, "sidebars", &COMPONENT_EXTENSIONS) {
            self.entry(&sidebars, EntryPointKind::Configuration);
        }
    }

    fn react_router(&mut self, directory: &str, known_paths: &[&str]) {
        let application = join(directory, ["app"]);
        for stem in ["routes", "entry.client", "entry.server"] {
            if let Some(file) = self.find_named(&application, stem, &COMPONENT_EXTENSIONS) {
                self.entry(&file, EntryPointKind::Framework);
            }
        }
        let root = self.find_named(&application, "root", &COMPONENT_EXTENSIONS);
        if let Some(root) = &root {
            self.entry(root, EntryPointKind::Route);
        }
        let routes = join(&application, ["routes"]);
        // `routes/about.tsx`, and `routes/about/route.tsx` beside its own modules.
        let route_files: Vec<&str> = files_under(known_paths, &routes)
            .filter(|path| {
                let (stem, extension) = stem_and_extension(path);
                SCRIPT_EXTENSIONS.contains(&extension)
                    && (parent_directory(path) == routes || stem == "route")
            })
            .collect();
        for path in route_files {
            self.entry(path, EntryPointKind::Route);
            if let Some(root) = &root {
                self.depend(path, root);
            }
        }
    }
}

/// A file of a SvelteKit route directory: `+page.svelte`, `+layout@(app).svelte`, `+page.server.ts`…
struct SvelteKitFile {
    /// `page`, `layout`, `error` or `server`.
    base: &'static str,
    /// The layout a page or layout resets to: `""` for `@`, `(app)` for `@(app)`.
    reset: Option<String>,
    /// A `.svelte` component, not a `load` module or an endpoint.
    component: bool,
}

impl SvelteKitFile {
    fn parse(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next()?.strip_prefix('+')?;
        let (head, rest) = name.split_once('.')?;
        let (base, reset) = match head.split_once('@') {
            Some((base, reset)) => (base, Some(reset.to_owned())),
            None => (head, None),
        };
        let base = ["page", "layout", "error", "server"]
            .into_iter()
            .find(|candidate| *candidate == base)?;
        Some(Self {
            base,
            reset,
            component: rest == "svelte",
        })
    }
}

/// Why a file is an entry point by conventions that hold everywhere.
fn general_kind(analysis: &FileAnalysis) -> Option<EntryPointKind> {
    let path = analysis.path.as_str();
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let directories: Vec<&str> = path.split('/').rev().skip(1).collect();
    let in_directory = |names: &[&str]| {
        directories
            .iter()
            .any(|directory| names.contains(directory))
    };
    if analysis.language == Language::Html || in_directory(&["public", "static"]) {
        return Some(EntryPointKind::Page);
    }
    if matches!(stem_and_extension(path).0, "service-worker" | "sw") {
        return Some(EntryPointKind::Framework);
    }
    let python = analysis.language == Language::Python;
    let test = file_name.contains(".test.")
        || file_name.contains(".spec.")
        || (python && (file_name.starts_with("test_") || file_name.ends_with("_test.py")))
        || file_name == "conftest.py"
        || ["setupTests.", "vitest.setup.", "jest.setup."]
            .iter()
            .any(|prefix| file_name.starts_with(prefix))
        || in_directory(&["__tests__", "tests", "test", "e2e", "spec", "__mocks__"]);
    if test {
        return Some(EntryPointKind::Test);
    }
    if file_name.contains(".stories.") || file_name.contains(".story.") {
        return Some(EntryPointKind::Story);
    }
    let configuration = file_name.contains(".config.")
        || (file_name.starts_with('.') && file_name.contains("rc."))
        || matches!(file_name, "setup.py" | "manage.py" | "noxfile.py");
    if configuration {
        return Some(EntryPointKind::Configuration);
    }
    if [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| file_name.ends_with(suffix))
    {
        return Some(EntryPointKind::TypeDeclaration);
    }
    let rust = analysis.language == Language::Rust;
    if rust
        && (matches!(file_name, "main.rs" | "lib.rs" | "build.rs")
            || in_directory(&["bin", "examples", "benches"]))
    {
        return Some(EntryPointKind::Crate);
    }
    if matches!(file_name, "__init__.py" | "__main__.py") {
        return Some(EntryPointKind::Package);
    }
    if analysis.executable || in_directory(&["scripts", "bin", "tools", "entrypoints", "packs"]) {
        return Some(EntryPointKind::Script);
    }
    None
}

/// Directories holding a file whose name starts with `prefix` (`svelte.config.`).
fn configured_directories<'a>(
    known_paths: &'a [&'a str],
    prefix: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    known_paths.iter().filter_map(move |path| {
        let (directory, file_name) = path.rsplit_once('/').unwrap_or(("", path));
        file_name.starts_with(prefix).then_some(directory)
    })
}

/// Known files under `directory` (not the tree root), at any depth.
fn files_under<'a>(
    known_paths: &'a [&'a str],
    directory: &str,
) -> impl Iterator<Item = &'a str> + 'a {
    let prefix = format!("{directory}/");
    known_paths
        .iter()
        .copied()
        .filter(move |path| path.starts_with(&prefix))
}

fn has_files_under(known_paths: &[&str], directory: &str) -> bool {
    files_under(known_paths, directory).next().is_some()
}

/// `start`, then each enclosing directory up to and including `top`.
fn ancestors<'a>(start: &'a str, top: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let mut next = Some(start);
    std::iter::from_fn(move || {
        let current = next?;
        next = (current != top && current.len() > top.len()).then(|| parent_directory(current));
        Some(current)
    })
}

/// `app/blog/page.tsx` → (`page`, `tsx`); `icon.png` → (`icon`, `png`).
fn stem_and_extension(path: &str) -> (&str, &str) {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let stem = file_name.split('.').next().unwrap_or(file_name);
    let extension = file_name
        .rsplit_once('.')
        .map_or("", |(_, extension)| extension);
    (stem, extension)
}

#[cfg(test)]
mod tests {
    use super::EntryPointKind::{self, *};
    use crate::analysis::{FileAnalysis, Language};
    use crate::language::analyze_file;
    use crate::resolution::{
        Resolution, ResolutionOptions, parse_cargo_manifest, parse_package_json,
        resolve_dependencies,
    };

    /// Resolves a tree, reading its `package.json` and `Cargo.toml` files.
    fn resolve(files: &[(&str, &str)]) -> Resolution {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let manifests = |name: &'static str| {
            files
                .iter()
                .filter(move |(path, _)| path.rsplit('/').next() == Some(name))
        };
        let options = ResolutionOptions {
            node_packages: manifests("package.json")
                .filter_map(|(path, text)| parse_package_json(path, text).unwrap())
                .collect(),
            cargo_packages: manifests("Cargo.toml")
                .filter_map(|(path, text)| parse_cargo_manifest(path, text).unwrap())
                .collect(),
            ..ResolutionOptions::default()
        };
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        resolve_dependencies(&analyses, &known, &options)
    }

    fn entry_points(resolution: &Resolution) -> Vec<(&str, EntryPointKind)> {
        resolution
            .entry_points
            .iter()
            .map(|entry_point| (entry_point.path.as_str(), entry_point.kind))
            .collect()
    }

    /// Framework dependencies, sorted.
    fn framework(resolution: &Resolution) -> Vec<(&str, &str)> {
        let mut dependencies: Vec<(&str, &str)> = resolution
            .framework_dependencies
            .iter()
            .map(|dependency| (dependency.source.as_str(), dependency.target.as_str()))
            .collect();
        dependencies.sort_unstable();
        dependencies
    }

    /// Paths of a tree whose content does not matter.
    fn empty<'a>(paths: &[&'a str]) -> Vec<(&'a str, &'a str)> {
        paths.iter().map(|path| (*path, "")).collect()
    }

    #[test]
    fn sveltekit_routes_render_in_their_layouts_and_load_their_data() {
        // Shaped like vera, with `@` resets and route groups.
        let resolution = resolve(&empty(&[
            "svelte.config.js",
            "src/app.html",
            "src/hooks.server.ts",
            "src/params/integer.ts",
            "src/lib/index.ts",
            "src/lib/Unused.svelte",
            "src/routes/+layout.svelte",
            "src/routes/+layout.ts",
            "src/routes/+page.svelte",
            "src/routes/+page.ts",
            "src/routes/+error.svelte",
            "src/routes/(app)/+layout.svelte",
            "src/routes/(app)/games/+page.svelte",
            "src/routes/(app)/games/+page.server.ts",
            "src/routes/(app)/games/[id]/+page@.svelte",
            "src/routes/(app)/settings/(nested)/+layout.svelte",
            "src/routes/(app)/settings/(nested)/profile/+page@(app).svelte",
            "src/routes/(app)/settings/(nested)/theme/+page.svelte",
            "src/routes/api/+server.ts",
        ]));
        assert_eq!(
            framework(&resolution),
            [
                (
                    "src/routes/(app)/+layout.svelte",
                    "src/routes/+layout.svelte"
                ),
                (
                    "src/routes/(app)/games/+page.svelte",
                    "src/routes/(app)/+layout.svelte"
                ),
                (
                    "src/routes/(app)/games/+page.svelte",
                    "src/routes/(app)/games/+page.server.ts"
                ),
                (
                    "src/routes/(app)/games/[id]/+page@.svelte",
                    "src/routes/+layout.svelte"
                ),
                (
                    "src/routes/(app)/settings/(nested)/+layout.svelte",
                    "src/routes/(app)/+layout.svelte"
                ),
                (
                    "src/routes/(app)/settings/(nested)/profile/+page@(app).svelte",
                    "src/routes/(app)/+layout.svelte"
                ),
                (
                    "src/routes/(app)/settings/(nested)/theme/+page.svelte",
                    "src/routes/(app)/settings/(nested)/+layout.svelte"
                ),
                ("src/routes/+error.svelte", "src/routes/+layout.svelte"),
                ("src/routes/+layout.svelte", "src/routes/+layout.ts"),
                ("src/routes/+page.svelte", "src/routes/+layout.svelte"),
                ("src/routes/+page.svelte", "src/routes/+page.ts"),
            ]
        );
        let kinds = entry_points(&resolution);
        for (path, kind) in [
            ("svelte.config.js", Configuration),
            ("src/app.html", Framework),
            ("src/hooks.server.ts", Framework),
            ("src/params/integer.ts", Framework),
            ("src/lib/index.ts", Package),
            ("src/routes/+layout.ts", Route),
            ("src/routes/(app)/games/[id]/+page@.svelte", Route),
            ("src/routes/api/+server.ts", Route),
        ] {
            assert!(kinds.contains(&(path, kind)), "{path} should be {kind:?}");
        }
        assert_eq!(kinds.len(), 18);
        assert!(
            !kinds
                .iter()
                .any(|(path, _)| *path == "src/lib/Unused.svelte")
        );
    }

    #[test]
    fn a_svelte_configuration_without_routes_is_a_plain_application() {
        // Shaped like ernest: Svelte through Vite, started from `index.html`.
        let resolution = resolve(&[
            ("svelte.config.js", ""),
            ("vite.config.ts", ""),
            (
                "package.json",
                r#"{"name": "ernest", "scripts": {"dev": "vite"}}"#,
            ),
            (
                "index.html",
                r#"<div id="app"></div><script type="module" src="/src/main.ts"></script>"#,
            ),
            ("src/main.ts", "import App from './App.svelte';"),
            ("src/App.svelte", "<main />"),
            ("src/routes/+page.svelte", ""),
        ]);
        // A `src/routes` folder makes it SvelteKit: here without it.
        let without_routes: Vec<(&str, EntryPointKind)> = entry_points(&resolution)
            .into_iter()
            .filter(|(path, _)| !path.starts_with("src/routes"))
            .collect();
        assert_eq!(
            without_routes,
            [
                ("index.html", Page),
                ("src/main.ts", Package),
                ("svelte.config.js", Configuration),
                ("vite.config.ts", Configuration),
            ]
        );
        let resolution = resolve(&[
            ("svelte.config.js", ""),
            ("index.html", ""),
            ("src/main.ts", ""),
        ]);
        assert!(resolution.framework_dependencies.is_empty());
        assert_eq!(
            entry_points(&resolution),
            [("index.html", Page), ("svelte.config.js", Configuration)]
        );
    }

    #[test]
    fn next_routes_render_in_their_nearest_layout() {
        let resolution = resolve(&empty(&[
            "web/next.config.mjs",
            "web/middleware.ts",
            "web/app/layout.tsx",
            "web/app/page.tsx",
            "web/app/robots.ts",
            "web/app/opengraph-image.tsx",
            "web/app/(shop)/layout.tsx",
            "web/app/(shop)/cart/page.tsx",
            "web/app/(shop)/cart/loading.tsx",
            "web/app/api/products/route.ts",
            "web/app/components/Button.tsx",
            "web/pages/_app.tsx",
            "web/pages/_document.tsx",
            "web/pages/legacy/report.tsx",
        ]));
        assert_eq!(
            framework(&resolution),
            [
                (
                    "web/app/(shop)/cart/loading.tsx",
                    "web/app/(shop)/layout.tsx"
                ),
                ("web/app/(shop)/cart/page.tsx", "web/app/(shop)/layout.tsx"),
                ("web/app/(shop)/layout.tsx", "web/app/layout.tsx"),
                ("web/app/page.tsx", "web/app/layout.tsx"),
                ("web/pages/legacy/report.tsx", "web/pages/_app.tsx"),
                ("web/pages/legacy/report.tsx", "web/pages/_document.tsx"),
            ]
        );
        assert_eq!(
            entry_points(&resolution),
            [
                ("web/app/(shop)/cart/loading.tsx", Route),
                ("web/app/(shop)/cart/page.tsx", Route),
                ("web/app/(shop)/layout.tsx", Route),
                ("web/app/api/products/route.ts", Route),
                ("web/app/layout.tsx", Route),
                ("web/app/opengraph-image.tsx", Route),
                ("web/app/page.tsx", Route),
                ("web/app/robots.ts", Route),
                ("web/middleware.ts", Framework),
                ("web/next.config.mjs", Configuration),
                ("web/pages/_app.tsx", Route),
                ("web/pages/_document.tsx", Route),
                ("web/pages/legacy/report.tsx", Route),
            ]
        );
    }

    #[test]
    fn react_router_routes_render_in_the_root() {
        let resolution = resolve(&empty(&[
            "react-router.config.ts",
            "app/root.tsx",
            "app/routes.ts",
            "app/entry.client.tsx",
            "app/routes/home.tsx",
            "app/routes/blog/route.tsx",
            "app/routes/blog/Post.tsx",
            "app/components/Nav.tsx",
        ]));
        assert_eq!(
            framework(&resolution),
            [
                ("app/routes/blog/route.tsx", "app/root.tsx"),
                ("app/routes/home.tsx", "app/root.tsx"),
            ]
        );
        assert_eq!(
            entry_points(&resolution),
            [
                ("app/entry.client.tsx", Framework),
                ("app/root.tsx", Route),
                ("app/routes.ts", Framework),
                ("app/routes/blog/route.tsx", Route),
                ("app/routes/home.tsx", Route),
                ("react-router.config.ts", Configuration),
            ]
        );
    }

    #[test]
    fn docusaurus_pages_theme_and_site_alias() {
        // Shaped like Excalidraw's developer documentation.
        let resolution = resolve(&[
            ("dev-docs/docusaurus.config.js", ""),
            ("dev-docs/sidebars.js", ""),
            ("dev-docs/src/pages/index.tsx", ""),
            (
                "dev-docs/src/theme/MDXComponents.js",
                "import Highlight from '@site/src/components/Highlight';",
            ),
            ("dev-docs/src/components/Highlight.js", ""),
        ]);
        assert_eq!(
            entry_points(&resolution),
            [
                ("dev-docs/docusaurus.config.js", Configuration),
                ("dev-docs/sidebars.js", Configuration),
                ("dev-docs/src/pages/index.tsx", Route),
                ("dev-docs/src/theme/MDXComponents.js", Framework),
            ]
        );
        assert_eq!(
            resolution.dependencies[0].target,
            "dev-docs/src/components/Highlight.js"
        );
    }

    #[test]
    fn general_conventions_and_their_order() {
        let resolution = resolve(&[
            ("index.html", ""),
            ("public/embed.js", ""),
            ("src/sw.js", ""),
            ("src/a.test.ts", ""),
            ("src/__tests__/helpers.ts", ""),
            ("scripts/check.spec.ts", ""),
            ("tests/fixtures.py", ""),
            ("test_parser.py", ""),
            ("parser_test.py", ""),
            ("conftest.py", ""),
            ("src/setupTests.ts", ""),
            ("src/Button.stories.tsx", ""),
            ("vite.config.ts", ""),
            (".eslintrc.cjs", ""),
            ("setup.py", ""),
            ("src/env.d.ts", ""),
            ("analysis/__init__.py", ""),
            ("analysis/__main__.py", ""),
            ("scripts/build.mjs", ""),
            ("cli.py", "if __name__ == '__main__':\n    main()"),
            ("run.js", "#!/usr/bin/env node\nmain();"),
            ("crate/src/main.rs", ""),
            ("crate/examples/demo.rs", ""),
            ("src/util.ts", ""),
            ("src/test_helpers.ts", ""),
            ("analysis/model.py", ""),
        ]);
        assert_eq!(
            entry_points(&resolution),
            [
                (".eslintrc.cjs", Configuration),
                ("analysis/__init__.py", Package),
                ("analysis/__main__.py", Package),
                ("cli.py", Script),
                ("conftest.py", Test),
                ("crate/examples/demo.rs", Crate),
                ("crate/src/main.rs", Crate),
                ("index.html", Page),
                ("parser_test.py", Test),
                ("public/embed.js", Page),
                ("run.js", Script),
                ("scripts/build.mjs", Script),
                // A test, though under `scripts/`.
                ("scripts/check.spec.ts", Test),
                ("setup.py", Configuration),
                ("src/Button.stories.tsx", Story),
                ("src/__tests__/helpers.ts", Test),
                ("src/a.test.ts", Test),
                ("src/env.d.ts", TypeDeclaration),
                ("src/setupTests.ts", Test),
                ("src/sw.js", Framework),
                ("test_parser.py", Test),
                ("tests/fixtures.py", Test),
                ("vite.config.ts", Configuration),
            ]
        );
    }

    #[test]
    fn what_packages_expose_and_run() {
        let resolution = resolve(&[
            (
                "lib/package.json",
                r#"{"name": "lib", "exports": {".": "./src/index.ts", "./parts/*": "./src/parts/*.js", "./internal/*": null},
                    "bin": {"lib": "./cli.js"}, "scripts": {"generate": "node build/generate.mjs && tsc"}}"#,
            ),
            ("lib/src/index.ts", ""),
            ("lib/src/parts/a.ts", ""),
            ("lib/src/parts/deep/b.ts", ""),
            ("lib/src/parts/c/index.ts", ""),
            ("lib/src/internal.ts", ""),
            ("lib/build/generate.mjs", ""),
            ("lib/cli.js", ""),
            // Without `exports`, every file can be imported: none is an entry point.
            ("ui/package.json", r#"{"name": "ui"}"#),
            ("ui/button.ts", ""),
            (
                "engine/Cargo.toml",
                "[package]\nname = \"engine\"\n[lib]\npath = \"core.rs\"\n[[bin]]\nname = \"run\"\npath = \"commands/run.rs\"",
            ),
            ("engine/core.rs", ""),
            ("engine/commands/run.rs", ""),
            ("engine/commands/shared.rs", ""),
        ]);
        assert_eq!(
            entry_points(&resolution),
            [
                ("engine/commands/run.rs", Crate),
                ("engine/core.rs", Crate),
                ("lib/build/generate.mjs", Script),
                ("lib/cli.js", Script),
                ("lib/src/index.ts", Package),
                ("lib/src/parts/a.ts", Package),
                ("lib/src/parts/c/index.ts", Package),
                ("lib/src/parts/deep/b.ts", Package),
            ]
        );
    }
}
