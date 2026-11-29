//! Rust: module paths from the file layout of each crate's `src/` directory.
//!
//! A crate is a `src/` directory holding `lib.rs` or `main.rs`; its name is
//! the directory above `src/` with `-` turned into `_` (the usual Cargo
//! convention, since `Cargo.toml` is not read). Inline `mod x { … }` blocks
//! are not modules here: their contents belong to the enclosing file.

use std::collections::{HashMap, HashSet};

use super::{PathResolution, parent_directory};
use crate::analysis::{FileAnalysis, ImportPath, TypeUsage};
use crate::language::Language;

pub(super) struct RustResolver<'a> {
    crate_names: HashMap<String, usize>,
    /// `(crate, module path)` → file. The crate root has the empty module path.
    modules: HashMap<(usize, Vec<String>), &'a str>,
    /// File → `(crate, module path)`, for files inside a crate's `src/`.
    file_modules: HashMap<&'a str, (usize, Vec<String>)>,
    /// File → type names it declares.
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

impl<'a> RustResolver<'a> {
    pub(super) fn new(known: &'a HashSet<&'a str>, analyses: &'a [FileAnalysis]) -> Self {
        let mut files: Vec<&'a str> = known
            .iter()
            .copied()
            .filter(|path| path.ends_with(".rs"))
            .collect();
        files.sort_unstable();

        let mut source_directories: Vec<&str> = files
            .iter()
            .filter(|path| path.ends_with("/lib.rs") || path.ends_with("/main.rs"))
            .map(|path| parent_directory(path))
            .filter(|directory| *directory == "src" || directory.ends_with("/src"))
            .collect();
        source_directories.sort_unstable();
        source_directories.dedup();

        let mut crate_names = HashMap::new();
        for (crate_index, directory) in source_directories.iter().enumerate() {
            let package_directory = parent_directory(directory);
            if let Some(name) = package_directory
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
            {
                crate_names.insert(name.replace('-', "_"), crate_index);
            }
        }

        let mut modules = HashMap::new();
        let mut file_modules = HashMap::new();
        for &file in &files {
            // The innermost `src/` wins for crates nested inside other packages.
            let Some((crate_index, relative)) = source_directories
                .iter()
                .enumerate()
                .filter_map(|(index, directory)| {
                    file.strip_prefix(directory)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .map(|relative| (index, relative))
                })
                .max_by_key(|(index, _)| source_directories[*index].len())
            else {
                continue;
            };
            let module_path: Vec<String> = match relative {
                "lib.rs" | "main.rs" => Vec::new(),
                _ => {
                    let mut components: Vec<String> = relative
                        .trim_end_matches(".rs")
                        .split('/')
                        .map(str::to_owned)
                        .collect();
                    if components.last().is_some_and(|last| last == "mod") {
                        components.pop();
                    }
                    components
                }
            };
            // A crate with both roots shares one module tree; `lib.rs` is its root.
            if relative == "lib.rs" {
                modules.insert((crate_index, module_path.clone()), file);
            } else {
                modules
                    .entry((crate_index, module_path.clone()))
                    .or_insert(file);
            }
            file_modules.insert(file, (crate_index, module_path));
        }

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
        let resolver = RustResolver::new(&known, analyses);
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

    #[test]
    fn type_usages_resolve_through_uses_globs_and_qualified_paths() {
        let analyses = workspace();
        let known: HashSet<&str> = analyses
            .iter()
            .map(|analysis| analysis.path.as_str())
            .collect();
        let resolver = RustResolver::new(&known, &analyses);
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
