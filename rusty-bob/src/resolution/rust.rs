//! Rust: module paths from the file layout of each Cargo package.
//!
//! A package is a directory holding `Cargo.toml` (passed in as
//! [`CargoPackage`]s) or a `src/` with `lib.rs` or `main.rs`. Its `src/` is one
//! module tree, rooted at `lib.rs` (or `main.rs`) and imported by the crate
//! name from `Cargo.toml`, else by the directory name with `-` turned into `_`.
//! Its `tests/`, `examples/`, `benches/` and `src/bin/` are shared trees whose
//! top-level files are crate roots of their own (`tests/api.rs` declaring
//! `mod common;` reaches `tests/common/mod.rs`). Files the manifest names as
//! targets (`[lib] path`, `[[bin]] path`, …) and build scripts are crate roots
//! too, with the modules their `mod` declarations lead to; `#[path = "…"]`
//! attributes are followed. Inline `mod x { … }` blocks are not modules here:
//! their contents belong to the enclosing file.

use std::collections::{HashMap, HashSet};

use super::cargo::CargoPackage;
use super::{PathResolution, join, parent_directory};
use crate::analysis::{FileAnalysis, ImportPath, Language, TypeUsage};
use crate::dependency::DependencyKind;

pub(super) struct RustResolver<'a> {
    known: &'a HashSet<&'a str>,
    /// Crate name → index of its library module tree.
    crate_names: HashMap<String, usize>,
    /// `(module tree, module path)` → file. A library tree's root has the empty path.
    modules: HashMap<(usize, Vec<String>), &'a str>,
    /// File → `(module tree, module path)`, for files inside a module tree.
    file_modules: HashMap<&'a str, (usize, Vec<String>)>,
    /// File → names it declares at top level.
    declarations: HashMap<&'a str, HashSet<&'a str>>,
}

/// A path resolved to the module file that defines it.
struct ModuleTarget<'a> {
    crate_index: usize,
    module_path: Vec<String>,
    file: &'a str,
    /// Path segments beyond the module: the item named inside it, if any.
    remaining: Vec<String>,
}

enum Target<'a> {
    Module(ModuleTarget<'a>),
    External(String),
    Unresolved,
}

/// A directory whose `.rs` files form one module namespace.
struct ModuleTree {
    directory: String,
    /// `tests/`, `examples/`, `benches/`, `src/bin/`: every top-level file is a crate root.
    shared: bool,
}

const SHARED_TREES: [&str; 4] = ["tests", "examples", "benches", "src/bin"];

impl<'a> RustResolver<'a> {
    pub(super) fn new(
        known: &'a HashSet<&'a str>,
        analyses: &'a [FileAnalysis],
        packages: &[CargoPackage],
    ) -> Self {
        let mut files: Vec<&'a str> = known
            .iter()
            .copied()
            .filter(|path| path.ends_with(".rs"))
            .collect();
        files.sort_unstable();

        let mut package_directories: Vec<String> = files
            .iter()
            .filter(|path| path.ends_with("/lib.rs") || path.ends_with("/main.rs"))
            .filter_map(|path| {
                let directory = parent_directory(path);
                (directory == "src" || directory.ends_with("/src"))
                    .then(|| parent_directory(directory).to_owned())
            })
            .chain(packages.iter().map(|package| package.directory.clone()))
            .collect();
        package_directories.sort_unstable();
        package_directories.dedup();

        let holds_files = |directory: &str| {
            let prefix = format!("{directory}/");
            files.iter().any(|file| file.starts_with(&prefix))
        };
        let mut trees: Vec<ModuleTree> = Vec::new();
        let mut crate_names = HashMap::new();
        for package_directory in &package_directories {
            let source = join(package_directory, ["src"]);
            if holds_files(&source) {
                let crate_name = packages
                    .iter()
                    .find(|package| &package.directory == package_directory)
                    .map(|package| package.crate_name.clone())
                    .or_else(|| {
                        package_directory
                            .rsplit('/')
                            .next()
                            .filter(|name| !name.is_empty())
                            .map(|name| name.replace('-', "_"))
                    });
                if let Some(crate_name) = crate_name {
                    crate_names.insert(crate_name, trees.len());
                }
                trees.push(ModuleTree {
                    directory: source,
                    shared: false,
                });
            }
            for shared in SHARED_TREES {
                let directory = join(package_directory, shared.split('/'));
                if holds_files(&directory) {
                    trees.push(ModuleTree {
                        directory,
                        shared: true,
                    });
                }
            }
        }

        let mut modules = HashMap::new();
        let mut file_modules = HashMap::new();
        for &file in &files {
            // The innermost tree wins: `src/bin/` inside `src/`, nested packages.
            let Some((tree_index, relative)) = trees
                .iter()
                .enumerate()
                .filter_map(|(index, tree)| {
                    file.strip_prefix(tree.directory.as_str())
                        .and_then(|rest| rest.strip_prefix('/'))
                        .map(|relative| (index, relative))
                })
                .max_by_key(|(index, _)| trees[*index].directory.len())
            else {
                continue;
            };
            let mut components: Vec<String> = relative
                .trim_end_matches(".rs")
                .split('/')
                .map(str::to_owned)
                .collect();
            if trees[tree_index].shared {
                if components.len() == 1 {
                    // A crate root of its own, reachable from its siblings as a module.
                    modules.entry((tree_index, components)).or_insert(file);
                    file_modules.insert(file, (tree_index, Vec::new()));
                    continue;
                }
                if components
                    .last()
                    .is_some_and(|last| last == "mod" || last == "main")
                {
                    components.pop();
                }
            } else if relative == "lib.rs" || relative == "main.rs" {
                components.clear();
            } else if components.last().is_some_and(|last| last == "mod") {
                components.pop();
            }
            // A crate with both roots shares one module tree; `lib.rs` is its root.
            if relative == "lib.rs" {
                modules.insert((tree_index, components.clone()), file);
            } else {
                modules
                    .entry((tree_index, components.clone()))
                    .or_insert(file);
            }
            file_modules.insert(file, (tree_index, components));
        }

        let mut tree_count = trees.len();
        for package in packages {
            let library = package.library_root.iter().map(|root| (root, true));
            let others = package.crate_roots.iter().map(|root| (root, false));
            for (root, is_library) in library.chain(others) {
                let Some(&file) = known.get(root.as_str()) else {
                    continue;
                };
                // Already the root of a crate of the standard layout.
                if file_modules
                    .get(file)
                    .is_some_and(|(_, module_path)| module_path.is_empty())
                {
                    continue;
                }
                modules.insert((tree_count, Vec::new()), file);
                file_modules.insert(file, (tree_count, Vec::new()));
                if is_library {
                    crate_names.insert(package.crate_name.clone(), tree_count);
                }
                tree_count += 1;
            }
        }
        let rust_analyses: HashMap<&str, &FileAnalysis> = analyses
            .iter()
            .filter(|analysis| analysis.language == Language::Rust)
            .map(|analysis| (analysis.path.as_str(), analysis))
            .collect();
        follow_module_declarations(known, &rust_analyses, &mut modules, &mut file_modules);

        let declarations = analyses
            .iter()
            .filter(|analysis| analysis.language == Language::Rust)
            .map(|analysis| {
                (
                    analysis.path.as_str(),
                    analysis.declarations.iter().map(String::as_str).collect(),
                )
            })
            .collect();

        Self {
            known,
            crate_names,
            modules,
            file_modules,
            declarations,
        }
    }

    #[cfg(test)]
    pub(super) fn resolve(&self, file: &FileAnalysis, path: &ImportPath) -> PathResolution {
        self.resolve_with_item(file, path).0
    }

    /// The module file of the path, and the item it names inside that module
    /// (`crate::ptp::Reader` → `ptp.rs`, `Reader`).
    pub(super) fn resolve_with_item(
        &self,
        file: &FileAnalysis,
        path: &ImportPath,
    ) -> (PathResolution, Option<String>) {
        if let Some(declared) = &path.file {
            return match self.known.contains(declared.as_str()) {
                true => (PathResolution::Files(vec![declared.clone()]), None),
                false => (PathResolution::Unresolved, None),
            };
        }
        match self.resolve_path(&file.path, &path.segments) {
            Target::Module(target) => (
                PathResolution::Files(vec![target.file.to_owned()]),
                target.remaining.into_iter().next(),
            ),
            Target::External(name) => (PathResolution::External(name), None),
            Target::Unresolved => (PathResolution::Unresolved, None),
        }
    }

    /// `crate::`, `self::`, `super::`, a child module of the current module,
    /// a crate of the tree, or else an external crate (`std`, `serde`…).
    fn resolve_path(&self, file: &str, segments: &[String]) -> Target<'a> {
        let context = self.file_modules.get(file);
        let Some(first) = segments.first() else {
            return Target::Unresolved;
        };
        match (first.as_str(), context) {
            ("crate", Some((crate_index, _))) => {
                self.longest_module(*crate_index, Vec::new(), &segments[1..])
            }
            ("self", Some((crate_index, module_path))) => {
                self.longest_module(*crate_index, module_path.clone(), &segments[1..])
            }
            ("super", Some((crate_index, module_path))) => {
                let supers = segments
                    .iter()
                    .take_while(|segment| *segment == "super")
                    .count();
                match module_path.len().checked_sub(supers) {
                    Some(kept) => self.longest_module(
                        *crate_index,
                        module_path[..kept].to_vec(),
                        &segments[supers..],
                    ),
                    None => Target::Unresolved,
                }
            }
            ("crate" | "self" | "super", None) => Target::Unresolved,
            (name, _) => {
                if let Some((crate_index, module_path)) = context {
                    let mut child = module_path.clone();
                    child.push(name.to_owned());
                    if self.modules.contains_key(&(*crate_index, child)) {
                        return self.longest_module(*crate_index, module_path.clone(), segments);
                    }
                }
                match self.crate_names.get(name) {
                    Some(&crate_index) => {
                        self.longest_module(crate_index, Vec::new(), &segments[1..])
                    }
                    None => Target::External(name.to_owned()),
                }
            }
        }
    }

    /// The deepest module along `base` + `rest`: the rest of the path may name
    /// items inside that module (`crate::ptp::DeviceInfo` → `ptp.rs`).
    fn longest_module(&self, crate_index: usize, base: Vec<String>, rest: &[String]) -> Target<'a> {
        for length in (0..=rest.len()).rev() {
            let mut module_path = base.clone();
            module_path.extend_from_slice(&rest[..length]);
            if let Some(&file) = self.modules.get(&(crate_index, module_path.clone())) {
                return Target::Module(ModuleTarget {
                    crate_index,
                    module_path,
                    file,
                    remaining: rest[length..].to_vec(),
                });
            }
        }
        Target::Unresolved
    }

    /// A type name is in scope when the file declares it, a `use` names it,
    /// or a glob `use` brings in a module declaring it. Qualified paths
    /// (`usb::Transport`) resolve their first segment the same way.
    pub(super) fn resolve_type_usage(
        &self,
        file: &FileAnalysis,
        usage: &TypeUsage,
    ) -> Option<String> {
        let paths = || file.imports.iter().flat_map(|import| &import.paths);
        let (first, rest) = usage.used_type.split_first()?;

        if rest.is_empty() && self.declares(&file.path, first) {
            return None;
        }
        if let Some(path) = paths().find(|path| path.local_name() == Some(first.as_str())) {
            return match self.resolve_path(&file.path, &path.segments) {
                Target::Module(target) if rest.is_empty() => Some(target.file.to_owned()),
                Target::Module(target) => {
                    match self.longest_module(target.crate_index, target.module_path, rest) {
                        Target::Module(inner) => Some(inner.file.to_owned()),
                        Target::External(_) | Target::Unresolved => None,
                    }
                }
                Target::External(_) | Target::Unresolved => None,
            };
        }
        if !rest.is_empty() {
            return match self.resolve_path(&file.path, &usage.used_type) {
                Target::Module(target) => Some(target.file.to_owned()),
                Target::External(_) | Target::Unresolved => None,
            };
        }
        paths().filter(|path| path.wildcard).find_map(|path| {
            match self.resolve_path(&file.path, &path.segments) {
                Target::Module(target) if self.declares(target.file, first) => {
                    Some(target.file.to_owned())
                }
                _ => None,
            }
        })
    }

    fn declares(&self, file: &str, type_name: &str) -> bool {
        self.declarations
            .get(file)
            .is_some_and(|declared| declared.contains(type_name))
    }
}

/// Adds the module files that `mod` declarations lead to and the directory
/// layout did not place: the children of crate roots outside the standard
/// layout, and `#[path = "…"]` modules, which win over the layout.
fn follow_module_declarations<'a>(
    known: &'a HashSet<&'a str>,
    analyses: &HashMap<&str, &FileAnalysis>,
    modules: &mut HashMap<(usize, Vec<String>), &'a str>,
    file_modules: &mut HashMap<&'a str, (usize, Vec<String>)>,
) {
    let mut pending: Vec<&'a str> = file_modules.keys().copied().collect();
    pending.sort_unstable();
    while let Some(file) = pending.pop() {
        let (Some(analysis), Some((tree, module_path))) =
            (analyses.get(file), file_modules.get(file).cloned())
        else {
            continue;
        };
        let declarations = analysis
            .imports
            .iter()
            .filter(|import| import.kind == DependencyKind::ModuleDeclaration)
            .flat_map(|import| &import.paths);
        for path in declarations {
            // `["self", inline modules…, name]`.
            let Some(("self", relative)) = path
                .segments
                .split_first()
                .map(|(first, rest)| (first.as_str(), rest))
            else {
                continue;
            };
            let mut child_path = module_path.clone();
            child_path.extend_from_slice(relative);
            let child = match &path.file {
                Some(declared) => known.get(declared.as_str()).copied(),
                None if modules.contains_key(&(tree, child_path.clone())) => continue,
                None => default_module_file(known, file, module_path.is_empty(), relative),
            };
            let Some(child) = child else {
                continue;
            };
            modules.insert((tree, child_path.clone()), child);
            if !file_modules.contains_key(child) {
                file_modules.insert(child, (tree, child_path));
                pending.push(child);
            }
        }
    }
}

/// The file of `mod name;` declared in `file` (inside inline modules, if
/// `relative` holds more than the name): next to a crate root or `mod.rs`,
/// else in the directory named after the file.
fn default_module_file<'a>(
    known: &'a HashSet<&'a str>,
    file: &str,
    is_crate_root: bool,
    relative: &[String],
) -> Option<&'a str> {
    let base = if is_crate_root || file == "mod.rs" || file.ends_with("/mod.rs") {
        parent_directory(file)
    } else {
        file.trim_end_matches(".rs")
    };
    let module = join(base, relative.iter().map(String::as_str));
    [format!("{module}.rs"), join(&module, ["mod.rs"])]
        .iter()
        .find_map(|candidate| known.get(candidate.as_str()).copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::analyze_file;

    /// A workspace shaped like mtpkit: a library crate and a binary using it.
    fn workspace() -> Vec<FileAnalysis> {
        [
            ("core-lib/src/lib.rs", "pub mod ptp;\npub mod usb;\nuse crate::ptp::Reader;"),
            ("core-lib/src/ptp.rs", "use anyhow::Result;\npub struct Reader;\npub struct DeviceInfo;"),
            ("core-lib/src/usb.rs", "use crate::ptp::{self, DeviceInfo};\npub struct Transport { info: DeviceInfo, reader: ptp::Reader }"),
            ("core-lib/src/session/mod.rs", "use super::usb::Transport;\nuse crate::missing::Thing;\npub struct Session { transport: Transport }\nmod tests { use super::*; }"),
            ("core-lib/src/session/pipe.rs", "use super::Session;\nuse super::super::ptp::*;\nstruct Pipe { session: Session, reader: Reader }"),
            ("cli/src/main.rs", "mod shell;\nuse core_lib::session::Session;\nuse shell::Shell;\nuse std::fmt;"),
            ("cli/src/shell.rs", "use core_lib::usb;\npub struct Shell { transport: usb::Transport }"),
        ]
        .into_iter()
        .map(|(path, source_code)| analyze_file(Language::Rust, source_code.as_bytes(), path))
        .collect()
    }

    fn resolved_imports(analyses: &[FileAnalysis], file: usize) -> Vec<PathResolution> {
        let known: HashSet<&str> = analyses
            .iter()
            .map(|analysis| analysis.path.as_str())
            .collect();
        let resolver = RustResolver::new(&known, analyses, &[]);
        analyses[file]
            .imports
            .iter()
            .flat_map(|import| {
                import
                    .paths
                    .iter()
                    .map(|path| resolver.resolve(&analyses[file], path))
            })
            .collect()
    }

    fn files(path: &str) -> PathResolution {
        PathResolution::Files(vec![path.to_owned()])
    }

    #[test]
    fn crate_self_and_super_paths() {
        let analyses = workspace();
        assert_eq!(
            resolved_imports(&analyses, 2),
            [files("core-lib/src/ptp.rs"), files("core-lib/src/ptp.rs")]
        );
        assert_eq!(
            resolved_imports(&analyses, 3),
            [
                files("core-lib/src/usb.rs"),
                // `crate::missing` falls back to the crate root, which may re-export it.
                files("core-lib/src/lib.rs"),
                // `use super::*` inside `mod tests` is the file itself.
                files("core-lib/src/session/mod.rs"),
            ]
        );
        assert_eq!(
            resolved_imports(&analyses, 4),
            [
                files("core-lib/src/session/mod.rs"),
                files("core-lib/src/ptp.rs")
            ]
        );
    }

    #[test]
    fn workspace_crates_child_modules_and_externals() {
        let analyses = workspace();
        assert_eq!(
            resolved_imports(&analyses, 5),
            [
                // `mod shell;`
                files("cli/src/shell.rs"),
                files("core-lib/src/session/mod.rs"),
                files("cli/src/shell.rs"),
                PathResolution::External("std".to_owned()),
            ]
        );
        assert_eq!(
            resolved_imports(&analyses, 1),
            [PathResolution::External("anyhow".to_owned())]
        );
    }

    fn resolve_all(
        files: &[(&str, &str)],
        packages: &[CargoPackage],
    ) -> Vec<(String, Vec<PathResolution>)> {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .map(|(path, source_code)| analyze_file(Language::Rust, source_code.as_bytes(), path))
            .collect();
        let known: HashSet<&str> = analyses
            .iter()
            .map(|analysis| analysis.path.as_str())
            .collect();
        let resolver = RustResolver::new(&known, &analyses, packages);
        analyses
            .iter()
            .map(|analysis| {
                (
                    analysis.path.clone(),
                    analysis
                        .imports
                        .iter()
                        .flat_map(|import| {
                            import
                                .paths
                                .iter()
                                .map(|path| resolver.resolve(analysis, path))
                        })
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn cargo_names_tests_and_binaries() {
        let tree = [
            ("src/lib.rs", "pub mod board;"),
            ("src/board.rs", "pub struct Board;"),
            ("src/bin/cli.rs", "use millennium::board::Board;\nmod args;"),
            ("src/bin/args.rs", ""),
            (
                "tests/parity.rs",
                "mod common;\nuse common::fixture;\nuse millennium::board;",
            ),
            (
                "tests/common/mod.rs",
                "use crate::common::helper;\npub fn fixture() {}",
            ),
        ];
        let package = CargoPackage {
            directory: String::new(),
            crate_name: "millennium".to_owned(),
            library_root: None,
            crate_roots: Vec::new(),
        };
        let resolved = resolve_all(&tree, &[package]);
        let imports = |path: &str| {
            resolved
                .iter()
                .find(|(file, _)| file == path)
                .map(|(_, imports)| imports.clone())
                .unwrap_or_default()
        };
        assert_eq!(imports("src/lib.rs"), [files("src/board.rs")]);
        assert_eq!(
            imports("src/bin/cli.rs"),
            [files("src/board.rs"), files("src/bin/args.rs")]
        );
        assert_eq!(
            imports("tests/parity.rs"),
            [
                files("tests/common/mod.rs"),
                files("tests/common/mod.rs"),
                files("src/board.rs")
            ]
        );
        assert_eq!(
            imports("tests/common/mod.rs"),
            [files("tests/common/mod.rs")]
        );

        // Without the manifest, the root crate has no name: `millennium` is external.
        let unnamed = resolve_all(&tree, &[]);
        let cli = &unnamed
            .iter()
            .find(|(file, _)| file == "src/bin/cli.rs")
            .expect("analysed")
            .1;
        assert_eq!(cli[0], PathResolution::External("millennium".to_owned()));
    }

    #[test]
    fn manifest_targets_build_scripts_and_path_attributes() {
        let tree = [
            // A rustlings-like exercise: a `[[bin]]` outside the standard layout.
            (
                "exercises/iterators5.rs",
                "mod helpers;\nenum Progress { Done }\nmod tests { use super::*; use Progress::*; }",
            ),
            ("exercises/helpers.rs", "mod deeper;"),
            ("exercises/helpers/deeper.rs", ""),
            // A build script sharing a source file through `#[path]`.
            (
                "build.rs",
                "#[path = \"src/string_names.rs\"]\nmod string_names;\nuse string_names::property_name;",
            ),
            ("core/lib.rs", "pub mod string_names;\npub mod board;"),
            ("core/string_names.rs", ""),
            ("core/board.rs", ""),
            ("src/string_names.rs", "pub fn property_name() {}"),
            (
                "src/main.rs",
                "use kit::board;\nmod user_interface { }\nuse user_interface::AppWindow;",
            ),
        ];
        let package = CargoPackage {
            directory: String::new(),
            crate_name: "kit".to_owned(),
            library_root: Some("core/lib.rs".to_owned()),
            crate_roots: vec!["build.rs".to_owned(), "exercises/iterators5.rs".to_owned()],
        };
        let resolved = resolve_all(&tree, &[package]);
        let imports = |path: &str| {
            resolved
                .iter()
                .find(|(file, _)| file == path)
                .map(|(_, imports)| imports.clone())
                .unwrap_or_default()
        };
        assert_eq!(
            imports("exercises/iterators5.rs"),
            [
                files("exercises/helpers.rs"),
                // `super::*` and `Progress::*` in `mod tests`: the file itself.
                files("exercises/iterators5.rs"),
                files("exercises/iterators5.rs"),
            ]
        );
        assert_eq!(
            imports("exercises/helpers.rs"),
            [files("exercises/helpers/deeper.rs")]
        );
        assert_eq!(
            imports("build.rs"),
            [files("src/string_names.rs"), files("src/string_names.rs")]
        );
        // `[lib] path` gives the crate its root; an inline module is not a crate.
        assert_eq!(
            imports("src/main.rs"),
            [files("core/board.rs"), files("src/main.rs")]
        );
    }

    #[test]
    fn type_usages_resolve_through_uses_globs_and_qualified_paths() {
        let analyses = workspace();
        let known: HashSet<&str> = analyses
            .iter()
            .map(|analysis| analysis.path.as_str())
            .collect();
        let resolver = RustResolver::new(&known, &analyses, &[]);
        let targets = |file: usize| -> Vec<(String, Option<String>)> {
            analyses[file]
                .type_usages
                .iter()
                .map(|usage| {
                    (
                        usage.used_type.join("::"),
                        resolver.resolve_type_usage(&analyses[file], usage),
                    )
                })
                .collect()
        };
        let target = |name: &str, path: Option<&str>| (name.to_owned(), path.map(str::to_owned));
        assert_eq!(
            targets(2),
            [
                target("DeviceInfo", Some("core-lib/src/ptp.rs")),
                target("ptp::Reader", Some("core-lib/src/ptp.rs")),
            ]
        );
        assert_eq!(
            targets(4),
            [
                target("Session", Some("core-lib/src/session/mod.rs")),
                target("Reader", Some("core-lib/src/ptp.rs")),
            ]
        );
        assert_eq!(
            targets(6),
            [target("usb::Transport", Some("core-lib/src/usb.rs"))]
        );
    }
}
