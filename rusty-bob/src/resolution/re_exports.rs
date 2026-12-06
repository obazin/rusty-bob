//! Following re-exports to the file that defines an imported name:
//! JavaScript/TypeScript barrels (`export … from`), Rust `pub use`, and
//! Python modules importing a name that others import from them (typically
//! a package `__init__.py`).

use std::collections::{HashMap, HashSet};

use super::PathResolution;
use crate::analysis::{FileAnalysis, ImportPath, Language};
use crate::dependency::DependencyKind;

/// Resolves an import path of the given kind from a file: the target and
/// the item it names there.
pub(super) type ResolvePath<'a> =
    dyn Fn(&FileAnalysis, DependencyKind, &ImportPath) -> (PathResolution, Option<String>) + 'a;

pub(super) struct ReExportFollower<'a> {
    analyses: HashMap<&'a str, &'a FileAnalysis>,
    resolve: &'a ResolvePath<'a>,
}

/// The defining file, and the re-exporting files passed on the way, nearest first.
pub(super) struct Followed {
    pub(super) target: String,
    /// The name the item has in `target` (`Card` re-exported from
    /// `export { default as Card }` is `default` there); `None` when a
    /// re-export of the whole module (`export * as ns`) was reached.
    pub(super) item: Option<String>,
    pub(super) via: Vec<String>,
}

struct Step {
    file: String,
    item: Option<String>,
}

/// Re-export chains are short; this only guards against pathological input.
const MAXIMUM_STEPS: usize = 32;

impl<'a> ReExportFollower<'a> {
    pub(super) fn new(analyses: &'a [FileAnalysis], resolve: &'a ResolvePath<'a>) -> Self {
        Self {
            analyses: analyses
                .iter()
                .map(|analysis| (analysis.path.as_str(), analysis))
                .collect(),
            resolve,
        }
    }

    /// Starting from `file`, where `item` was imported, moves through
    /// re-exports until reaching a file that declares `item`, or one that
    /// neither declares nor re-exports it (then that file is the target).
    pub(super) fn follow(&self, file: &str, item: &str) -> Followed {
        let mut current = file.to_owned();
        let mut item = Some(item.to_owned());
        let mut via = Vec::new();
        let mut visited = HashSet::new();
        while let Some(name) = item.clone()
            && via.len() < MAXIMUM_STEPS
            && visited.insert((current.clone(), name.clone()))
        {
            let Some(step) = self.next_step(&current, &name) else {
                break;
            };
            via.push(std::mem::replace(&mut current, step.file));
            // `None`: re-exported as a whole module (`export * as ns`, `pub use m`); stop there.
            item = step.item;
        }
        Followed {
            target: current,
            item,
            via,
        }
    }

    fn next_step(&self, file: &str, item: &str) -> Option<Step> {
        let analysis = self.analyses.get(file)?;
        if declares(analysis, item) {
            return None;
        }
        let re_exports: Vec<(DependencyKind, &ImportPath)> = re_export_paths(analysis).collect();
        if let Some((kind, path)) = re_exports
            .iter()
            .find(|(_, path)| path.local_name() == Some(item))
        {
            return match (self.resolve)(analysis, *kind, path) {
                (PathResolution::Files(files), next_item) => {
                    files.into_iter().next().map(|file| Step {
                        file,
                        item: next_item,
                    })
                }
                (PathResolution::External(_) | PathResolution::Unresolved, _) => None,
            };
        }
        re_exports
            .iter()
            .filter(|(_, path)| path.wildcard)
            .find_map(|(kind, path)| match (self.resolve)(analysis, *kind, path) {
                (PathResolution::Files(files), _) => files
                    .into_iter()
                    .find(|candidate| self.provides(candidate, item, &mut HashSet::new())),
                _ => None,
            })
            .map(|file| Step {
                file,
                item: Some(item.to_owned()),
            })
    }

    /// Whether `item` can be imported from `file`: declared there, or
    /// re-exported by name or through a wildcard.
    fn provides(&self, file: &str, item: &str, visited: &mut HashSet<String>) -> bool {
        if !visited.insert(file.to_owned()) || visited.len() > MAXIMUM_STEPS {
            return false;
        }
        let Some(analysis) = self.analyses.get(file) else {
            return false;
        };
        if declares(analysis, item) {
            return true;
        }
        let re_exports: Vec<(DependencyKind, &ImportPath)> = re_export_paths(analysis).collect();
        if re_exports
            .iter()
            .any(|(_, path)| path.local_name() == Some(item))
        {
            return true;
        }
        re_exports
            .iter()
            .filter(|(_, path)| path.wildcard)
            .any(|(kind, path)| match (self.resolve)(analysis, *kind, path) {
                (PathResolution::Files(files), _) => files
                    .iter()
                    .any(|candidate| self.provides(candidate, item, visited)),
                _ => false,
            })
    }
}

fn declares(analysis: &FileAnalysis, item: &str) -> bool {
    analysis
        .declarations
        .iter()
        .any(|declaration| declaration == item)
}

/// The import paths through which a file passes names on, with their kind.
/// Python has no export syntax: any name a module imports can be imported from it.
fn re_export_paths(analysis: &FileAnalysis) -> impl Iterator<Item = (DependencyKind, &ImportPath)> {
    let python = analysis.language == Language::Python;
    analysis
        .imports
        .iter()
        .filter(move |import| python || import.kind == DependencyKind::ReExport)
        .flat_map(|import| import.paths.iter().map(|path| (import.kind, path)))
}
