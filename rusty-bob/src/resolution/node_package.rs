//! JavaScript and TypeScript packages of the tree, from their `package.json`.
//!
//! Workspaces (npm, yarn, pnpm) link a monorepo's packages by name, so a bare
//! specifier such as `@scope/ui` or `@scope/ui/button` may name a package of
//! the tree rather than a dependency. Reading the files is left to the
//! caller: this module turns their text into the entry points of a package.

use std::fmt;

use serde::Serialize;
use serde_json::Value;

use super::aliases::PathMapping;
use super::{join, normalize, parent_directory};

/// A package of the tree and the files its name leads to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodePackage {
    /// The directory holding `package.json`, relative to the tree root; `""` for the root.
    pub directory: String,
    /// `name`, as specifiers write it: `ui`, `@scope/ui`. Empty for a
    /// manifest without one, such as a monorepo root, which no specifier names.
    pub name: String,
    /// Specifier patterns (`@scope/ui`, `@scope/ui/*`) and the files they may
    /// mean, relative to the tree root, best first. A target is looked up like
    /// a relative specifier: as written, with an extension, as a directory
    /// index. None without a name.
    pub entry_points: Vec<PathMapping>,
    /// Files the package runs, relative to the tree root: the scripts its
    /// `scripts` commands name (`node scripts/build.mjs`, `tsx src/cli.ts`)
    /// and its `bin` executables. They may not exist, nor have an extension.
    pub scripts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageJsonError {
    message: String,
}

impl fmt::Display for PackageJsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PackageJsonError {}

/// Fields naming the package's main file: `source` (a common convention for
/// the unbuilt entry), then in the order TypeScript reads them, then what
/// bundlers and Node read.
const MAIN_FIELDS: [&str; 5] = ["source", "types", "typings", "module", "main"];

/// Parses the `package.json` at `path` (relative to the tree root).
///
/// The package itself (`@scope/ui`) leads to the targets of `exports["."]`,
/// then of the main fields, then to `src/index` and the package directory's
/// own index. Each other `exports` subpath (`./*`, `./button`) is a pattern
/// of its own; without `exports`, any subpath is a file of the package
/// directory. The targets of all conditions are kept in the order written,
/// except that build output (under `dist/`, `build/` or `out/`) comes last,
/// since the analysed tree rarely holds it.
pub fn parse_package_json(path: &str, text: &str) -> Result<Option<NodePackage>, PackageJsonError> {
    let manifest: Value = serde_json::from_str(text).map_err(|error| PackageJsonError {
        message: error.to_string(),
    })?;
    let directory = parent_directory(path);
    let in_package = |targets: Vec<String>| -> Vec<String> {
        targets
            .iter()
            .filter_map(|target| normalize(&join(directory, [target.as_str()])))
            .collect()
    };
    let scripts = in_package(script_files(&manifest));
    let Some(name) = manifest.get("name").and_then(Value::as_str) else {
        return Ok(Some(NodePackage {
            directory: directory.to_owned(),
            name: String::new(),
            entry_points: Vec::new(),
            scripts,
        }));
    };

    let mut subpaths = manifest.get("exports").map(export_subpaths);
    let mut root_targets = subpaths
        .as_mut()
        .and_then(|subpaths| {
            let root = subpaths.iter().position(|(subpath, _)| subpath == ".")?;
            Some(subpaths.remove(root).1)
        })
        .unwrap_or_default();
    root_targets.extend(
        MAIN_FIELDS
            .iter()
            .filter_map(|field| manifest.get(field).and_then(Value::as_str))
            .map(str::to_owned),
    );
    sort_by_preference(&mut root_targets);
    root_targets.extend(["src/index".to_owned(), ".".to_owned()]);

    let mut entry_points = vec![PathMapping {
        pattern: name.to_owned(),
        targets: in_package(root_targets),
    }];
    match subpaths {
        Some(subpaths) => {
            entry_points.extend(subpaths.into_iter().filter_map(|(subpath, mut targets)| {
                let rest = subpath.strip_prefix("./")?;
                sort_by_preference(&mut targets);
                Some(PathMapping {
                    pattern: format!("{name}/{rest}"),
                    targets: in_package(targets),
                })
            }))
        }
        None => entry_points.push(PathMapping {
            pattern: format!("{name}/*"),
            targets: in_package(vec!["*".to_owned()]),
        }),
    }
    Ok(Some(NodePackage {
        directory: directory.to_owned(),
        name: name.to_owned(),
        entry_points,
        scripts,
    }))
}

/// Extensions of the files a script command may run.
const SCRIPT_EXTENSIONS: [&str; 9] = ["js", "mjs", "cjs", "ts", "mts", "cts", "jsx", "tsx", "py"];

/// Files named by the `scripts` commands (`node scripts/build.mjs --watch`,
/// `vite-node ./src/seed.ts && echo done`, `--config=tools/a.js`) and by `bin`.
fn script_files(manifest: &Value) -> Vec<String> {
    let mut files = Vec::new();
    if let Some(Value::Object(scripts)) = manifest.get("scripts") {
        for command in scripts.values().filter_map(Value::as_str) {
            let words = command
                .split(|character: char| character.is_whitespace() || "&|;()".contains(character))
                .map(|word| word.trim_matches(|character| character == '"' || character == '\''))
                .map(|word| word.rsplit_once('=').map_or(word, |(_, value)| value));
            files.extend(
                words
                    .filter(|word| !word.starts_with('-') && !word.contains(['*', '$', ':']))
                    .filter(|word| {
                        word.rsplit_once('.').is_some_and(|(stem, extension)| {
                            !stem.is_empty() && SCRIPT_EXTENSIONS.contains(&extension)
                        })
                    })
                    .map(str::to_owned),
            );
        }
    }
    match manifest.get("bin") {
        Some(Value::String(file)) => files.push(file.clone()),
        Some(Value::Object(commands)) => {
            files.extend(
                commands
                    .values()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        _ => {}
    }
    files
}

/// `exports` as `(subpath, targets)` pairs. A string, a list or an object of
/// conditions is the package itself (`.`); an object whose keys start with
/// `.` maps subpaths.
fn export_subpaths(exports: &Value) -> Vec<(String, Vec<String>)> {
    match exports {
        Value::Object(map) if map.keys().any(|key| key.starts_with('.')) => map
            .iter()
            .map(|(subpath, value)| (subpath.clone(), export_targets(value)))
            .collect(),
        other => vec![(".".to_owned(), export_targets(other))],
    }
}

/// Every path a subpath's value may lead to, through nested conditions and
/// fallback lists. `null` excludes the subpath and leads nowhere.
fn export_targets(value: &Value) -> Vec<String> {
    let mut targets = Vec::new();
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(target) => targets.push(target.clone()),
            Value::Array(values) => pending.extend(values.iter().rev()),
            Value::Object(conditions) => pending.extend(conditions.values().rev()),
            _ => {}
        }
    }
    targets
}

/// Build output last, the order otherwise kept.
fn sort_by_preference(targets: &mut [String]) {
    targets.sort_by_key(|target| {
        target
            .split('/')
            .any(|segment| matches!(segment, "dist" | "build" | "out"))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(pattern: &str, targets: &[&str]) -> PathMapping {
        PathMapping {
            pattern: pattern.to_owned(),
            targets: targets.iter().map(|target| (*target).to_owned()).collect(),
        }
    }

    fn parse(path: &str, text: &str) -> Option<NodePackage> {
        parse_package_json(path, text).expect("valid JSON")
    }

    #[test]
    fn exports_conditions_keep_their_order_with_build_output_last() {
        // Shaped like Excalidraw's packages.
        let package = parse(
            "packages/common/package.json",
            r#"{
                "name": "@excalidraw/common",
                "main": "./dist/prod/index.js",
                "types": "./dist/types/common/src/index.d.ts",
                "exports": {
                    ".": {
                        "types": "./dist/types/common/src/index.d.ts",
                        "excalidraw-source": "./src/index.ts",
                        "default": "./dist/prod/index.js"
                    },
                    "./*": {
                        "types": "./dist/types/common/src/*.d.ts",
                        "excalidraw-source": "./src/*.js"
                    },
                    "./internal/*": null
                }
            }"#,
        )
        .expect("named");
        assert_eq!(package.directory, "packages/common");
        assert_eq!(package.name, "@excalidraw/common");
        assert_eq!(
            package.entry_points,
            [
                mapping(
                    "@excalidraw/common",
                    &[
                        "packages/common/src/index.ts",
                        "packages/common/dist/types/common/src/index.d.ts",
                        "packages/common/dist/prod/index.js",
                        "packages/common/dist/types/common/src/index.d.ts",
                        "packages/common/dist/prod/index.js",
                        "packages/common/src/index",
                        "packages/common",
                    ]
                ),
                mapping(
                    "@excalidraw/common/*",
                    &[
                        "packages/common/src/*.js",
                        "packages/common/dist/types/common/src/*.d.ts"
                    ]
                ),
                mapping("@excalidraw/common/internal/*", &[]),
            ]
        );
    }

    #[test]
    fn without_exports_the_main_fields_and_any_subpath_apply() {
        let package = parse(
            "ui/package.json",
            r#"{ "name": "ui", "main": "lib/index.js", "types": "lib/index.d.ts", "source": "src/main.tsx" }"#,
        )
        .expect("named");
        assert_eq!(
            package.entry_points,
            [
                mapping(
                    "ui",
                    &[
                        "ui/src/main.tsx",
                        "ui/lib/index.d.ts",
                        "ui/lib/index.js",
                        "ui/src/index",
                        "ui"
                    ]
                ),
                mapping("ui/*", &["ui/*"]),
            ]
        );
    }

    #[test]
    fn a_string_or_list_of_exports_is_the_package_itself() {
        let entry_points = |exports: &str| {
            parse(
                "package.json",
                &format!(r#"{{ "name": "tool", "exports": {exports} }}"#),
            )
            .expect("named")
            .entry_points
        };
        assert_eq!(
            entry_points(r#""./index.mjs""#),
            [mapping("tool", &["index.mjs", "src/index", ""])]
        );
        assert_eq!(
            entry_points(r#"[{ "types": "./esm.d.ts", "import": "./esm.js" }, "./cjs.js"]"#),
            [mapping(
                "tool",
                &["esm.d.ts", "esm.js", "cjs.js", "src/index", ""]
            )]
        );
    }

    #[test]
    fn unnamed_and_invalid_manifests() {
        let root = parse(
            "package.json",
            r#"{ "private": true, "scripts": { "seed": "tsx scripts/seed.ts" } }"#,
        )
        .expect("parsed");
        assert_eq!(root.name, "");
        assert!(root.entry_points.is_empty());
        assert_eq!(root.scripts, ["scripts/seed.ts"]);
        assert!(parse_package_json("package.json", "{").is_err());
    }

    #[test]
    fn scripts_and_executables_are_files_the_package_runs() {
        let package = parse(
            "tools/cli/package.json",
            r#"{
                "name": "cli",
                "bin": { "cli": "./bin/cli.js", "cli-dev": "src/dev.ts" },
                "scripts": {
                    "build": "node scripts/build.mjs --watch && tsc -p .",
                    "seed": "vite-node ./src/seed.ts; echo done",
                    "lint": "eslint --config=config/eslint.cjs 'src/**/*.ts'",
                    "python": "python3 tools/report.py | tee out.txt",
                    "env": "cross-env NODE_ENV=production webpack",
                    "remote": "node https://example.com/a.js",
                    "versions": "echo $npm_package_version.js"
                }
            }"#,
        )
        .expect("named");
        assert_eq!(
            package.scripts,
            [
                "tools/cli/scripts/build.mjs",
                "tools/cli/src/seed.ts",
                "tools/cli/config/eslint.cjs",
                "tools/cli/tools/report.py",
                "tools/cli/bin/cli.js",
                "tools/cli/src/dev.ts",
            ]
        );
        let library =
            parse("package.json", r#"{ "name": "lib", "bin": "cli.js" }"#).expect("named");
        assert_eq!(library.scripts, ["cli.js"]);
    }
}
