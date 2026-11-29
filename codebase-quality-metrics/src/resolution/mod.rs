//! Resolution of imports and type usages to the files that define them.
//!
//! Every rule here is a heuristic over file paths and declarations, plus the
//! JavaScript/TypeScript path aliases the caller passes in [`ResolutionOptions`].
//! No other build configuration (`Cargo.toml`, `sys.path`, Maven source sets)
//! is read. What cannot be matched to a file in the analysed tree is reported
//! as external (a package outside it) or unresolved (it looks local but no
//! file matches), never guessed.

mod aliases;
mod java;
mod javascript;
mod python;
mod rust;

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;

use crate::analysis::{FileAnalysis, ImportPath, TypeUsage};
use crate::dependency::{Dependency, DependencyKind};
use crate::language::Language;

pub use aliases::{
    PathAliases, PathMapping, TypeScriptConfig, TypeScriptConfigError, parse_typescript_config,
    path_aliases,
};

/// Configuration that file layout alone cannot reveal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolutionOptions {
    /// JavaScript/TypeScript path aliases, e.g. from [`path_aliases`]. SvelteKit's
    /// `$lib` is added for any directory holding a `svelte.config.*` that does
    /// not map it already.
    pub path_aliases: Vec<PathAliases>,
}

/// File-to-file dependencies of a source tree, plus what stayed outside it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Resolution {
    /// Both ends are file paths. Self-references are dropped and each
    /// `(source, target, kind)` appears once.
    pub dependencies: Vec<Dependency>,
    pub external_imports: Vec<ExternalImport>,
    pub unresolved_imports: Vec<UnresolvedImport>,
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
    let path_aliases = aliases::with_sveltekit_defaults(&options.path_aliases, &known);
    let javascript = javascript::JavaScriptResolver::new(&known, &path_aliases);
    let rust = rust::RustResolver::new(&known, analyses);

    let resolve_path = |analysis: &FileAnalysis, path: &ImportPath| match analysis.language {
        Language::Python => python.resolve(analysis, path),
        Language::Java => java.resolve(path),
        Language::JavaScript | Language::TypeScript => javascript.resolve(analysis, path),
        Language::Rust => rust.resolve(analysis, path),
    };
    let resolve_type = |analysis: &FileAnalysis, usage: &TypeUsage| match analysis.language {
        Language::Java => java.resolve_type_usage(analysis, usage),
        Language::Rust => rust.resolve_type_usage(analysis, usage),
        Language::Python | Language::JavaScript | Language::TypeScript => None,
    };

    let mut resolution = Resolution::default();
    let mut seen: HashSet<(String, String, DependencyKind)> = HashSet::new();
    let mut add_dependency = |resolution: &mut Resolution, source: &str, target: String, kind| {
        if target != source && seen.insert((source.to_owned(), target.clone(), kind)) {
            resolution
                .dependencies
                .push(Dependency::new(source, target, kind));
        }
    };

    for analysis in analyses {
        for import in &analysis.imports {
            let mut packages = BTreeSet::new();
            let mut unresolved = false;
            for path in &import.paths {
                match resolve_path(analysis, path) {
                    PathResolution::Files(targets) => {
                        for target in targets {
                            add_dependency(&mut resolution, &analysis.path, target, import.kind);
                        }
                    }
                    PathResolution::External(package) => {
                        packages.insert(package);
                    }
                    PathResolution::Unresolved => unresolved = true,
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
                add_dependency(
                    &mut resolution,
                    &analysis.path,
                    target,
                    DependencyKind::TypeUsage,
                );
            }
        }
    }
    resolution
}

/// `a/b/c.py` → `a/b`; `c.py` → the root, `""`.
fn parent_directory(path: &str) -> &str {
    path.rfind('/').map_or("", |index| &path[..index])
}

/// `directory` joined with `segments`, `/`-separated; the root is `""`.
fn join<'a>(directory: &str, segments: impl IntoIterator<Item = &'a str>) -> String {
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
fn normalize(path: &str) -> Option<String> {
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
