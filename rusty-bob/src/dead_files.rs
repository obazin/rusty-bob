//! Files nothing uses: those no file depends on, and those no entry point
//! reaches.
//!
//! Java files are left out: classes of the same package use each other
//! without an import, so a Java file without dependents may well be used.

use std::collections::{HashMap, HashSet};

use crate::analysis::{FileAnalysis, Language};
use crate::resolution::Resolution;

/// Analysed files, Java aside, that no file depends on (by import or by a
/// framework's convention) and that are not entry points. Sorted.
pub fn unreferenced_files(resolution: &Resolution, analyses: &[FileAnalysis]) -> Vec<String> {
    let referenced: HashSet<&str> = all_dependencies(resolution)
        .map(|(_, target)| target)
        .collect();
    let entry_points = entry_points(resolution);
    let mut files: Vec<String> = candidates(analyses)
        .filter(|path| !referenced.contains(path) && !entry_points.contains(path))
        .map(str::to_owned)
        .collect();
    files.sort_unstable();
    files
}

/// Analysed files, Java aside, that other files depend on but that no entry
/// point reaches, directly or through other files: code only dead code uses,
/// such as files using each other and nothing else. Files no file depends
/// on are left to [`unreferenced_files`]. Empty when the tree has no entry
/// point, since nothing then tells what runs. Sorted.
pub fn unreachable_files(resolution: &Resolution, analyses: &[FileAnalysis]) -> Vec<String> {
    let entry_points = entry_points(resolution);
    if entry_points.is_empty() {
        return Vec::new();
    }
    let mut targets: HashMap<&str, Vec<&str>> = HashMap::new();
    for (source, target) in all_dependencies(resolution) {
        targets.entry(source).or_default().push(target);
    }
    let mut reached: HashSet<&str> = entry_points.clone();
    let mut pending: Vec<&str> = entry_points.into_iter().collect();
    while let Some(file) = pending.pop() {
        for &target in targets.get(file).into_iter().flatten() {
            if reached.insert(target) {
                pending.push(target);
            }
        }
    }
    let referenced: HashSet<&str> = all_dependencies(resolution)
        .map(|(_, target)| target)
        .collect();
    let mut files: Vec<String> = candidates(analyses)
        .filter(|path| referenced.contains(path) && !reached.contains(path))
        .map(str::to_owned)
        .collect();
    files.sort_unstable();
    files
}

fn candidates(analyses: &[FileAnalysis]) -> impl Iterator<Item = &str> {
    analyses
        .iter()
        .filter(|analysis| analysis.language != Language::Java)
        .map(|analysis| analysis.path.as_str())
}

fn entry_points(resolution: &Resolution) -> HashSet<&str> {
    resolution
        .entry_points
        .iter()
        .map(|entry_point| entry_point.path.as_str())
        .collect()
}

/// `(source, target)` of every dependency, by import or by convention. The
/// re-exporting files an import went through are used by it too.
fn all_dependencies(resolution: &Resolution) -> impl Iterator<Item = (&str, &str)> {
    resolution
        .dependencies
        .iter()
        .chain(&resolution.framework_dependencies)
        .flat_map(|dependency| {
            std::iter::once(dependency.target.as_str())
                .chain(dependency.via.iter().map(String::as_str))
                .map(|target| (dependency.source.as_str(), target))
        })
        .filter(|(source, target)| source != target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::analyze_file;
    use crate::resolution::{ResolutionOptions, resolve_dependencies};

    /// `(unreferenced_files, unreachable_files)` of a tree.
    fn dead_files(files: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let resolution = resolve_dependencies(&analyses, &known, &ResolutionOptions::default());
        (
            unreferenced_files(&resolution, &analyses),
            unreachable_files(&resolution, &analyses),
        )
    }

    fn owned(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    #[test]
    fn files_nothing_depends_on_that_are_not_entry_points() {
        let (unreferenced, unreachable) = dead_files(&[
            (
                "index.html",
                r#"<script type="module" src="./src/main.ts"></script>"#,
            ),
            ("src/main.ts", "import { start } from './lib';\nstart();"),
            // Passed through by the barrel: used too.
            ("src/lib/index.ts", "export { start } from './start';"),
            ("src/lib/start.ts", "export function start() {}"),
            ("src/old.ts", "export const old = 1;"),
            ("src/old.test.ts", "import { old } from './old';"),
            ("src/forgotten.ts", "export const forgotten = 1;"),
            ("src/Forgotten.java", "class Forgotten {}"),
            ("README.md", ""),
        ]);
        assert_eq!(unreferenced, owned(&["src/forgotten.ts"]));
        assert!(unreachable.is_empty());
    }

    #[test]
    fn files_only_dead_files_depend_on_are_unreachable() {
        let (unreferenced, unreachable) = dead_files(&[
            ("src/main.ts", "import './used';"),
            ("src/used.ts", ""),
            ("package.json", ""),
            // A cycle nothing else uses: each depends on the other.
            (
                "src/ping.ts",
                "import { pong } from './pong';\nexport const ping = 1;",
            ),
            (
                "src/pong.ts",
                "import { ping } from './ping';\nexport const pong = 1;",
            ),
            // Used by a file nothing uses.
            ("src/orphan.ts", "import './helper';"),
            ("src/helper.ts", ""),
            ("vite.config.ts", ""),
        ]);
        // `src/main.ts` is no entry point without a `package.json` naming the package.
        assert_eq!(unreferenced, owned(&["src/main.ts", "src/orphan.ts"]));
        assert_eq!(
            unreachable,
            owned(&["src/helper.ts", "src/ping.ts", "src/pong.ts", "src/used.ts"])
        );
    }

    #[test]
    fn framework_and_configuration_references_keep_files_alive() {
        let (unreferenced, unreachable) = dead_files(&[
            ("svelte.config.js", ""),
            ("src/routes/+page.svelte", ""),
            ("src/routes/+page.ts", "export const load = () => ({});"),
            (
                "vite.config.ts",
                "export default { build: { input: './server/app.ts', outDir: './build' } };",
            ),
            ("server/app.ts", "import './routes';"),
            ("server/routes.ts", ""),
        ]);
        assert!(unreferenced.is_empty(), "{unreferenced:?}");
        assert!(unreachable.is_empty(), "{unreachable:?}");
    }

    #[test]
    fn nothing_is_unreachable_without_entry_points() {
        let (unreferenced, unreachable) = dead_files(&[
            ("src/ping.ts", "import './pong';"),
            ("src/pong.ts", "import './ping';"),
            ("src/alone.ts", ""),
        ]);
        assert_eq!(unreferenced, owned(&["src/alone.ts"]));
        assert!(unreachable.is_empty());
    }
}
