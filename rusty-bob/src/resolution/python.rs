//! Python: relative imports against the importing package, absolute imports
//! against every directory that could be a source root.

use std::collections::{HashMap, HashSet};

use super::{PathResolution, encloses, join, relative_base};
use crate::analysis::{FileAnalysis, ImportPath};

pub(super) struct PythonResolver<'a> {
    known: &'a HashSet<&'a str>,
    /// Dotted module path suffix → modules ending with it. `a/b/c.py` is listed
    /// under `a.b.c`, `b.c` and `c`, so absolute imports work from any source
    /// root (the tree root, `src/`, a script's own directory…).
    modules: HashMap<String, Vec<Module<'a>>>,
    /// Every directory or module name → the roots it sits directly under,
    /// including namespace packages (directories without `__init__.py`).
    names: HashMap<String, Vec<String>>,
}

struct Module<'a> {
    file: &'a str,
    /// The source root this module is importable from under that suffix.
    root: String,
}

impl<'a> PythonResolver<'a> {
    pub(super) fn new(known: &'a HashSet<&'a str>) -> Self {
        let mut modules: HashMap<String, Vec<Module<'a>>> = HashMap::new();
        let mut names: HashMap<String, Vec<String>> = HashMap::new();
        let mut files: Vec<&'a str> = known
            .iter()
            .copied()
            .filter(|path| path.ends_with(".py"))
            .collect();
        files.sort_unstable();
        for file in files {
            let mut components: Vec<&str> = file.trim_end_matches(".py").split('/').collect();
            if components.last() == Some(&"__init__") {
                components.pop();
            }
            for split in 0..components.len() {
                let root = components[..split].join("/");
                modules
                    .entry(components[split..].join("."))
                    .or_default()
                    .push(Module {
                        file,
                        root: root.clone(),
                    });
                let roots = names.entry(components[split].to_owned()).or_default();
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        Self {
            known,
            modules,
            names,
        }
    }

    #[cfg(test)]
    pub(super) fn resolve(&self, file: &FileAnalysis, path: &ImportPath) -> PathResolution {
        self.resolve_with_item(file, path).0
    }

    /// Longest importable prefix of the path wins: `from a.b import c` is
    /// `a/b/c.py` when `c` is a submodule, else `a/b.py` or `a/b/__init__.py`
    /// with `c` as the item, an attribute of that module.
    pub(super) fn resolve_with_item(
        &self,
        file: &FileAnalysis,
        path: &ImportPath,
    ) -> (PathResolution, Option<String>) {
        let segments: Vec<&str> = path.segments.iter().map(String::as_str).collect();
        let minimum = path.minimum_segments.min(segments.len());
        let item_after = |length: usize| segments.get(length).map(|item| (*item).to_owned());
        if path.relative_level > 0 {
            return match self.resolve_relative(&file.path, path.relative_level, &segments, minimum)
            {
                Some((target, length)) => (PathResolution::Files(vec![target]), item_after(length)),
                None => (PathResolution::Unresolved, None),
            };
        }
        for length in (minimum.max(1)..=segments.len()).rev() {
            let Some(candidates) = self.modules.get(&segments[..length].join(".")) else {
                continue;
            };
            let resolution = match choose(candidates, &file.path, length) {
                Some(target) => {
                    return (
                        PathResolution::Files(vec![target.to_owned()]),
                        item_after(length),
                    );
                }
                // Several local modules match: refuse to guess.
                None if length > 1 => PathResolution::Unresolved,
                // A lone top-level name matching a module outside the importer's
                // source roots is more likely an installed package of the same name.
                None => PathResolution::External(segments[0].to_owned()),
            };
            return (resolution, None);
        }
        let Some(package) = segments.first() else {
            return (PathResolution::Unresolved, None);
        };
        // `import local.missing` where `local` is a package of the tree: local, but absent.
        let local_package = self
            .names
            .get(*package)
            .is_some_and(|roots| roots.iter().any(|root| encloses(root, &file.path)));
        let resolution = if local_package {
            PathResolution::Unresolved
        } else {
            PathResolution::External((*package).to_owned())
        };
        (resolution, None)
    }

    /// The module file and how many segments it consumed.
    fn resolve_relative(
        &self,
        file: &str,
        relative_level: usize,
        segments: &[&str],
        minimum: usize,
    ) -> Option<(String, usize)> {
        let base = relative_base(file, relative_level)?;
        for length in (minimum..=segments.len()).rev() {
            let module = join(base, segments[..length].iter().copied());
            if length > 0 {
                let module_file = format!("{module}.py");
                if self.known.contains(module_file.as_str()) {
                    return Some((module_file, length));
                }
            }
            let package_file = join(&module, ["__init__.py"]);
            if self.known.contains(package_file.as_str()) {
                return Some((package_file, length));
            }
        }
        None
    }
}

/// Prefers modules whose source root contains the importing file, closest to
/// the tree root first. Otherwise accepts a module only if it is the single
/// match of a multi-segment path, which is unlikely to be a coincidence.
fn choose<'a>(
    candidates: &[Module<'a>],
    importer: &str,
    matched_segments: usize,
) -> Option<&'a str> {
    let best_enclosing = candidates
        .iter()
        .filter(|candidate| encloses(&candidate.root, importer))
        .min_by(|first, second| {
            first
                .root
                .len()
                .cmp(&second.root.len())
                .then_with(|| first.file.cmp(second.file))
        });
    if let Some(candidate) = best_enclosing {
        return Some(candidate.file);
    }
    match candidates {
        [single] if matched_segments > 1 => Some(single.file),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;

    const TREE: [&str; 9] = [
        "app.py",
        "api/__init__.py",
        "api/routes/__init__.py",
        "api/routes/report.py",
        "application/analysis_service.py",
        "domain/coupling/graph.py",
        "domain/coupling/lang/__init__.py",
        "domain/coupling/lang/base.py",
        "src/package/module.py",
    ];

    fn resolve_all(path: &str, source_code: &str) -> Vec<PathResolution> {
        let known: HashSet<&str> = TREE.into_iter().collect();
        let resolver = PythonResolver::new(&known);
        let analysis = analyze_file(Language::Python, source_code.as_bytes(), path);
        analysis
            .imports
            .iter()
            .flat_map(|import| {
                import
                    .paths
                    .iter()
                    .map(|path| resolver.resolve(&analysis, path))
            })
            .collect()
    }

    fn files(path: &str) -> PathResolution {
        PathResolution::Files(vec![path.to_owned()])
    }

    #[test]
    fn absolute_imports_prefer_submodules() {
        assert_eq!(
            resolve_all(
                "application/analysis_service.py",
                "from domain.coupling import graph\nfrom domain.coupling.lang import InternalDependency\nimport domain.coupling.lang.base as base"
            ),
            [
                files("domain/coupling/graph.py"),
                files("domain/coupling/lang/__init__.py"),
                files("domain/coupling/lang/base.py")
            ]
        );
    }

    #[test]
    fn relative_imports_start_from_the_package() {
        assert_eq!(
            resolve_all(
                "domain/coupling/lang/base.py",
                "from . import base\nfrom .base import X\nfrom .. import graph\nfrom ...missing import y\nfrom ....... import z\nfrom .missing import w"
            ),
            [
                files("domain/coupling/lang/base.py"),
                files("domain/coupling/lang/base.py"),
                files("domain/coupling/graph.py"),
                PathResolution::Unresolved,
                PathResolution::Unresolved,
                // The module part must exist: no fallback to `lang/__init__.py`.
                PathResolution::Unresolved,
            ]
        );
        assert_eq!(
            resolve_all(
                "app.py",
                "import domain.missing\nfrom api.gone import thing"
            ),
            [PathResolution::Unresolved, PathResolution::Unresolved]
        );
        assert_eq!(
            resolve_all("api/routes/report.py", "from . import ProjectIdRequest"),
            [files("api/routes/__init__.py")]
        );
    }

    #[test]
    fn packages_outside_the_tree_are_external() {
        assert_eq!(
            resolve_all(
                "app.py",
                "import os.path\nfrom fastapi.responses import JSONResponse\nimport numpy as np"
            ),
            [
                PathResolution::External("os".to_owned()),
                PathResolution::External("fastapi".to_owned()),
                PathResolution::External("numpy".to_owned())
            ]
        );
    }

    #[test]
    fn source_roots_are_inferred() {
        // `src/` contains the importer: resolved through that root.
        assert_eq!(
            resolve_all("src/package/other.py", "from package import module"),
            [files("src/package/module.py")]
        );
        // From outside `src/` (tests), a unique multi-segment match is still taken.
        assert_eq!(
            resolve_all("tests/test_module.py", "import package.module"),
            [files("src/package/module.py")]
        );
        // A bare name matching only a module deep inside another root is not a local import.
        assert_eq!(
            resolve_all("app.py", "import module"),
            [PathResolution::External("module".to_owned())]
        );
    }
}
