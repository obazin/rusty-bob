//! JavaScript and TypeScript: relative specifiers by Node/TypeScript file
//! lookup rules, bare ones through path aliases, then the tree's packages.

use std::collections::HashSet;

use super::aliases::{PathAliases, PathMapping, best_mapping};
use super::node_package::NodePackage;
use super::{PathResolution, encloses, join, normalize, relative_base};
use crate::analysis::{FileAnalysis, ImportPath};

/// Tried in order after the exact path: `./x` → `x.ts`, `x.tsx`, …, then `x/index.ts`, ….
const EXTENSIONS: [&str; 9] = ["ts", "tsx", "d.ts", "js", "jsx", "mjs", "cjs", "mts", "cts"];

/// TypeScript ES modules import `./x.js` meaning `./x.ts`, or the
/// declaration file `./x.d.ts`.
const COMPILED_EXTENSIONS: [(&str, &[&str]); 4] = [
    (".js", &["ts", "tsx", "d.ts"]),
    (".jsx", &["tsx"]),
    (".mjs", &["mts", "d.mts"]),
    (".cjs", &["cts", "d.cts"]),
];

pub(super) struct JavaScriptResolver<'a> {
    known: &'a HashSet<&'a str>,
    path_aliases: &'a [PathAliases],
    packages: &'a [NodePackage],
}

impl<'a> JavaScriptResolver<'a> {
    pub(super) fn new(
        known: &'a HashSet<&'a str>,
        path_aliases: &'a [PathAliases],
        packages: &'a [NodePackage],
    ) -> Self {
        Self {
            known,
            path_aliases,
            packages,
        }
    }

    /// The file, and the exported name taken from it.
    pub(super) fn resolve_with_item(
        &self,
        file: &FileAnalysis,
        path: &ImportPath,
    ) -> (PathResolution, Option<String>) {
        (self.resolve(file, path), path.item.clone())
    }

    /// Relative specifiers resolve from the importing file; bare ones through
    /// the path aliases of the nearest enclosing configuration, then the
    /// packages of the tree, else they are external packages (`react`,
    /// `@scope/name/sub`).
    pub(super) fn resolve(&self, file: &FileAnalysis, path: &ImportPath) -> PathResolution {
        if path.relative_level == 0 {
            return self
                .resolve_alias(file, path)
                .or_else(|| self.resolve_package(file, path))
                .unwrap_or_else(|| package(&path.segments));
        }
        // SvelteKit generates `./$types` for each route, outside the tree.
        if path.segments.last().is_some_and(|last| last == "$types") {
            return PathResolution::Files(Vec::new());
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
    /// the specifier goes on to be a package, as in TypeScript.
    fn resolve_alias(&self, file: &FileAnalysis, path: &ImportPath) -> Option<PathResolution> {
        let scope = self
            .path_aliases
            .iter()
            .filter(|scope| encloses(&scope.directory, &file.path))
            .max_by_key(|scope| scope.directory.len())?;
        let specifier = path.segments.join("/");
        let (mapping, captured) = best_mapping(&scope.mappings, &specifier)?;
        match self.find_target(mapping, captured) {
            Some(file) => Some(PathResolution::Files(vec![file])),
            None if mapping.pattern == "*" => None,
            None => Some(PathResolution::Unresolved),
        }
    }

    /// `None` when the specifier names no package of the tree. One that does
    /// but leads to no file (its entry points are only built output, say) is
    /// unresolved. A package enclosing the importing file wins over one of
    /// the same name elsewhere.
    fn resolve_package(&self, file: &FileAnalysis, path: &ImportPath) -> Option<PathResolution> {
        let specifier = path.segments.join("/");
        let package = self
            .packages
            .iter()
            .filter(|package| {
                !package.name.is_empty()
                    && specifier
                        .strip_prefix(package.name.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .min_by_key(|package| !encloses(&package.directory, &file.path))?;
        let found = best_mapping(&package.entry_points, &specifier)
            .and_then(|(mapping, captured)| self.find_target(mapping, captured));
        Some(match found {
            Some(file) => PathResolution::Files(vec![file]),
            None => PathResolution::Unresolved,
        })
    }

    /// The first target of `mapping`, with `*` replaced, that leads to a file.
    fn find_target(&self, mapping: &PathMapping, captured: &str) -> Option<String> {
        mapping
            .targets
            .iter()
            .filter_map(|target| normalize(&target.replace('*', captured)))
            .find_map(|target| self.find(&target))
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
pub(super) fn candidates(target: &str) -> Vec<String> {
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
        let resolver = JavaScriptResolver::new(&known, &[], &[]);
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
    fn sveltekit_generated_types_lead_nowhere() {
        let known: HashSet<&str> = ["src/routes/+page.svelte"].into_iter().collect();
        let resolver = JavaScriptResolver::new(&known, &[], &[]);
        let page = analyze_file(
            Language::Svelte,
            b"<script lang=\"ts\">\n  import type { PageData } from './$types';\n</script>",
            "src/routes/+page.svelte",
        );
        assert_eq!(
            resolver.resolve(&page, &page.imports[0].paths[0]),
            PathResolution::Files(Vec::new())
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
        let aliases = crate::resolution::aliases::with_framework_defaults(aliases, tree);
        let resolver = JavaScriptResolver::new(&known, &aliases, &[]);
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
    fn workspace_packages_resolve_after_aliases() {
        let tree = [
            "tsconfig.json",
            "packages/common/src/index.ts",
            "packages/common/src/colors.ts",
            "packages/common/src/global.d.ts",
            "packages/element/src/index.ts",
            "packages/legacy/index.js",
            "packages/built/package.json",
            "examples/demo/node_modules/.keep",
            "examples/demo/src/main.tsx",
            "examples/demo/vendor/common/index.ts",
            "packages/app/src/App.tsx",
        ];
        let known: HashSet<&str> = tree.into_iter().collect();
        let manifest = |path: &str, text: &str| {
            crate::resolution::node_package::parse_package_json(path, text)
                .expect("valid JSON")
                .expect("named")
        };
        let packages = [
            manifest(
                "packages/common/package.json",
                r#"{ "name": "@kit/common", "exports": { ".": { "types": "./dist/index.d.ts", "source": "./src/index.ts" }, "./*": { "source": "./src/*.js" } } }"#,
            ),
            manifest(
                "packages/element/package.json",
                r#"{ "name": "@kit/element", "main": "./dist/index.js" }"#,
            ),
            manifest("packages/legacy/package.json", r#"{ "name": "legacy" }"#),
            manifest(
                "packages/built/package.json",
                r#"{ "name": "built", "exports": "./dist/index.js" }"#,
            ),
            // A same-named copy: only files inside it get it.
            manifest(
                "examples/demo/vendor/common/package.json",
                r#"{ "name": "@kit/common" }"#,
            ),
        ];
        // `baseUrl: "."`: the catch-all alias finds no file and lets packages answer.
        let aliases = [PathAliases {
            directory: String::new(),
            mappings: vec![mapping("*", &["*"])],
        }];
        let resolver = JavaScriptResolver::new(&known, &aliases, &packages);
        let resolve = |file: &str, source_code: &str| -> Vec<PathResolution> {
            let analysis = analyze_file(Language::Tsx, source_code.as_bytes(), file);
            analysis
                .imports
                .iter()
                .map(|import| resolver.resolve(&analysis, &import.paths[0]))
                .collect()
        };
        assert_eq!(
            resolve(
                "packages/app/src/App.tsx",
                "import { a } from '@kit/common';\nimport { b } from '@kit/common/colors';\nimport { c } from '@kit/element';\nimport d from 'legacy';\nimport e from 'built';\nimport f from '@kit/commons';\nimport g from 'react';\nimport h from '@kit/common/missing';\nimport '@kit/common/global';"
            ),
            [
                files("packages/common/src/index.ts"),
                // `./src/*.js` means the TypeScript source.
                files("packages/common/src/colors.ts"),
                // `main` is build output; `src/index` is the fallback.
                files("packages/element/src/index.ts"),
                files("packages/legacy/index.js"),
                // Named in the tree, but only built output: unresolved, not external.
                PathResolution::Unresolved,
                PathResolution::External("@kit/commons".to_owned()),
                PathResolution::External("react".to_owned()),
                PathResolution::Unresolved,
                // `./src/*.js` may also mean a declaration file.
                files("packages/common/src/global.d.ts"),
            ]
        );
        assert_eq!(
            resolve(
                "examples/demo/vendor/common/index.ts",
                "import x from '@kit/common';"
            ),
            [files("examples/demo/vendor/common/index.ts")]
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
