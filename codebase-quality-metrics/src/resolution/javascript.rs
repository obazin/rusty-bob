//! JavaScript and TypeScript: relative specifiers by Node/TypeScript file lookup rules.

use std::collections::HashSet;

use super::{PathResolution, join, relative_base};
use crate::analysis::{FileAnalysis, ImportPath};

/// Tried in order after the exact path: `./x` → `x.ts`, `x.tsx`, …, then `x/index.ts`, ….
const EXTENSIONS: [&str; 9] = ["ts", "tsx", "d.ts", "js", "jsx", "mjs", "cjs", "mts", "cts"];

/// TypeScript ES modules import `./x.js` meaning `./x.ts`.
const COMPILED_EXTENSIONS: [(&str, &[&str]); 4] = [
    (".js", &["ts", "tsx"]),
    (".jsx", &["tsx"]),
    (".mjs", &["mts"]),
    (".cjs", &["cts"]),
];

pub(super) struct JavaScriptResolver<'a> {
    known: &'a HashSet<&'a str>,
}

impl<'a> JavaScriptResolver<'a> {
    pub(super) fn new(known: &'a HashSet<&'a str>) -> Self {
        Self { known }
    }

    /// Bare specifiers (`react`, `@scope/name/sub`) are packages; path aliases
    /// from `tsconfig.json` are not read, so they come out as packages too.
    pub(super) fn resolve(&self, file: &FileAnalysis, path: &ImportPath) -> PathResolution {
        if path.relative_level == 0 {
            return match path.segments.as_slice() {
                [] => PathResolution::Unresolved,
                [scope, name, ..] if scope.starts_with('@') => {
                    PathResolution::External(format!("{scope}/{name}"))
                }
                [package, ..] => PathResolution::External(package.clone()),
            };
        }
        let Some(target) = relative_base(&file.path, path.relative_level)
            .and_then(|base| normalize(&join(base, path.segments.iter().map(String::as_str))))
        else {
            return PathResolution::Unresolved;
        };
        match candidates(&target)
            .into_iter()
            .find(|candidate| self.known.contains(candidate.as_str()))
        {
            Some(found) => PathResolution::Files(vec![found]),
            None => PathResolution::Unresolved,
        }
    }
}

/// Files a specifier may mean, in lookup order: exact, TypeScript source of
/// a compiled name, with an extension, then a directory index.
fn candidates(target: &str) -> Vec<String> {
    let mut candidates = vec![target.to_owned()];
    for (compiled, sources) in COMPILED_EXTENSIONS {
        if let Some(stem) = target.strip_suffix(compiled) {
            candidates.extend(sources.iter().map(|source| format!("{stem}.{source}")));
        }
    }
    candidates.extend(
        EXTENSIONS
            .iter()
            .map(|extension| format!("{target}.{extension}")),
    );
    candidates.extend(
        EXTENSIONS
            .iter()
            .map(|extension| join(target, [format!("index.{extension}").as_str()])),
    );
    candidates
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::{Language, analyze_file};

    const TREE: [&str; 7] = [
        "src/app.ts",
        "src/util.ts",
        "src/components/index.tsx",
        "src/legacy.js",
        "src/esm.ts",
        "src/styles.css",
        "lib/helper.mjs",
    ];

    fn resolve_all(source_code: &str) -> Vec<PathResolution> {
        let known: HashSet<&str> = TREE.into_iter().collect();
        let resolver = JavaScriptResolver::new(&known);
        let analysis = analyze_file(Language::TypeScript, source_code.as_bytes(), "src/app.ts");
        analysis
            .imports
            .iter()
            .map(|import| resolver.resolve(&analysis, &import.paths[0]))
            .collect()
    }

    fn files(path: &str) -> PathResolution {
        PathResolution::Files(vec![path.to_owned()])
    }

    #[test]
    fn relative_specifiers_follow_lookup_rules() {
        assert_eq!(
            resolve_all(
                "import a from './util';\nimport b from './components';\nimport c from './legacy';\nimport d from './esm.js';\nimport './styles.css';\nimport e from '../lib/helper.mjs';\nimport f from './gone';\nimport g from '../../outside';"
            ),
            [
                files("src/util.ts"),
                files("src/components/index.tsx"),
                files("src/legacy.js"),
                files("src/esm.ts"),
                files("src/styles.css"),
                files("lib/helper.mjs"),
                PathResolution::Unresolved,
                PathResolution::Unresolved,
            ]
        );
    }

    #[test]
    fn bare_specifiers_are_packages() {
        assert_eq!(
            resolve_all(
                "import react from 'react';\nimport x from '@scope/name/sub';\nconst fs = require('node:fs');"
            ),
            [
                PathResolution::External("react".to_owned()),
                PathResolution::External("@scope/name".to_owned()),
                PathResolution::External("node:fs".to_owned()),
            ]
        );
    }
}
