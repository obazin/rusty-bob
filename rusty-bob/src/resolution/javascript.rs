//! JavaScript and TypeScript: relative specifiers by Node/TypeScript file lookup rules.

use std::collections::HashSet;

use super::aliases::{PathAliases, best_mapping};
use super::{PathResolution, encloses, join, normalize, relative_base};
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
    path_aliases: &'a [PathAliases],
}

impl<'a> JavaScriptResolver<'a> {
    pub(super) fn new(known: &'a HashSet<&'a str>, path_aliases: &'a [PathAliases]) -> Self {
        Self {
            known,
            path_aliases,
        }
    }

    /// Relative specifiers resolve from the importing file; bare ones through
    /// the path aliases of the nearest enclosing configuration, else they are
    /// packages (`react`, `@scope/name/sub`).
    /// The file, and the exported name taken from it.
    pub(super) fn resolve_with_item(
        &self,
        file: &FileAnalysis,
        path: &ImportPath,
    ) -> (PathResolution, Option<String>) {
        (self.resolve(file, path), path.item.clone())
    }

    pub(super) fn resolve(&self, file: &FileAnalysis, path: &ImportPath) -> PathResolution {
        if path.relative_level == 0 {
            if let Some(resolution) = self.resolve_alias(file, path) {
                return resolution;
            }
            return package(&path.segments);
        }
        let Some(target) = relative_base(&file.path, path.relative_level)
            .and_then(|base| normalize(&join(base, path.segments.iter().map(String::as_str))))
        else {
            return PathResolution::Unresolved;
        };
        match self.find(&target) {
            Some(found) => PathResolution::Files(vec![found]),
            None => PathResolution::Unresolved,
        }
    }

    /// `None` when no alias pattern matches. A matching pattern that leads to
    /// no file is unresolved, except the catch-all `*` (from `baseUrl`), where
    /// the specifier falls back to being a package, as in TypeScript.
    fn resolve_alias(&self, file: &FileAnalysis, path: &ImportPath) -> Option<PathResolution> {
        let scope = self
            .path_aliases
            .iter()
            .filter(|scope| encloses(&scope.directory, &file.path))
            .max_by_key(|scope| scope.directory.len())?;
        let specifier = path.segments.join("/");
        let (mapping, captured) = best_mapping(&scope.mappings, &specifier)?;
        let found = mapping
            .targets
            .iter()
            .filter_map(|target| normalize(&target.replacen('*', captured, 1)))
            .find_map(|target| self.find(&target));
        Some(match found {
            Some(file) => PathResolution::Files(vec![file]),
            None if mapping.pattern == "*" => package(&path.segments),
            None => PathResolution::Unresolved,
        })
    }

    fn find(&self, target: &str) -> Option<String> {
        candidates(target)
            .into_iter()
            .find(|candidate| self.known.contains(candidate.as_str()))
    }
}

/// The package a bare specifier names: `react/jsx-runtime` → `react`, `@scope/name/sub` → `@scope/name`.
fn package(segments: &[String]) -> PathResolution {
    match segments {
        [] => PathResolution::Unresolved,
        [scope, name, ..] if scope.starts_with('@') => {
            PathResolution::External(format!("{scope}/{name}"))
        }
        [package, ..] => PathResolution::External(package.clone()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;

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
        let resolver = JavaScriptResolver::new(&known, &[]);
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

    fn resolve_with_aliases(
        tree: &[&str],
        aliases: &[PathAliases],
        file: &str,
        source_code: &str,
    ) -> Vec<PathResolution> {
        let known: HashSet<&str> = tree.iter().copied().collect();
        let aliases = crate::resolution::aliases::with_sveltekit_defaults(aliases, tree);
        let resolver = JavaScriptResolver::new(&known, &aliases);
        let analysis = analyze_file(Language::TypeScript, source_code.as_bytes(), file);
        analysis
            .imports
            .iter()
            .map(|import| resolver.resolve(&analysis, &import.paths[0]))
            .collect()
    }

    fn mapping(pattern: &str, targets: &[&str]) -> crate::resolution::PathMapping {
        crate::resolution::PathMapping {
            pattern: pattern.to_owned(),
            targets: targets.iter().map(|target| (*target).to_owned()).collect(),
        }
    }

    #[test]
    fn sveltekit_lib_resolves_without_any_tsconfig() {
        let tree = [
            "svelte.config.js",
            "src/routes/+page.ts",
            "src/lib/index.ts",
            "src/lib/stores/game.svelte.ts",
        ];
        assert_eq!(
            resolve_with_aliases(
                &tree,
                &[],
                "src/routes/+page.ts",
                "import a from '$lib';\nimport b from '$lib/stores/game.svelte';\nimport c from '$lib/missing';\nimport d from '$app/navigation';"
            ),
            [
                files("src/lib/index.ts"),
                files("src/lib/stores/game.svelte.ts"),
                PathResolution::Unresolved,
                PathResolution::External("$app".to_owned()),
            ]
        );
    }

    #[test]
    fn tsconfig_paths_and_base_url() {
        let tree = [
            "src/components/Button.tsx",
            "src/util/format.ts",
            "src/main.ts",
        ];
        let aliases = [PathAliases {
            directory: String::new(),
            mappings: vec![mapping("@/*", &["src/*"]), mapping("*", &["src/*"])],
        }];
        assert_eq!(
            resolve_with_aliases(
                &tree,
                &aliases,
                "src/main.ts",
                "import a from '@/components/Button';\nimport b from 'util/format';\nimport c from 'react';\nimport d from '@/gone';"
            ),
            [
                files("src/components/Button.tsx"),
                files("src/util/format.ts"),
                PathResolution::External("react".to_owned()),
                PathResolution::Unresolved,
            ]
        );
    }

    #[test]
    fn the_nearest_configuration_applies() {
        let tree = [
            "web/src/a.ts",
            "web/src/shared.ts",
            "src/shared.ts",
            "src/b.ts",
        ];
        let aliases = [
            PathAliases {
                directory: String::new(),
                mappings: vec![mapping("~/*", &["src/*"])],
            },
            PathAliases {
                directory: "web".to_owned(),
                mappings: vec![mapping("~/*", &["web/src/*"])],
            },
        ];
        assert_eq!(
            resolve_with_aliases(&tree, &aliases, "web/src/a.ts", "import x from '~/shared';"),
            [files("web/src/shared.ts")]
        );
        assert_eq!(
            resolve_with_aliases(&tree, &aliases, "src/b.ts", "import x from '~/shared';"),
            [files("src/shared.ts")]
        );
    }
}
