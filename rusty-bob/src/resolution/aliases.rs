//! Path aliases for JavaScript and TypeScript imports: `compilerOptions.paths`
//! and `baseUrl` from `tsconfig.json`/`jsconfig.json`, and SvelteKit's `$lib`.
//!
//! Reading configuration files is left to the caller: this module parses
//! their text and composes `extends` chains into [`PathAliases`].

use std::fmt;

use serde::Serialize;
use serde_json::Value;

use super::{join, normalize, parent_directory};

/// The aliases that apply to files under one directory, typically the
/// directory of a `tsconfig.json`. The nearest enclosing directory wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathAliases {
    /// Relative to the tree root; `""` for the root itself.
    pub directory: String,
    pub mappings: Vec<PathMapping>,
}

/// `"$lib/*": ["src/lib/*"]`: a pattern with at most one `*`, and the paths
/// it maps to, relative to the tree root, tried in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathMapping {
    pub pattern: String,
    pub targets: Vec<String>,
}

/// What path resolution needs from one `tsconfig.json`/`jsconfig.json`, as written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeScriptConfig {
    /// `extends`, a string or (TypeScript 5) a list; nearest parent first.
    pub extends: Vec<String>,
    /// `compilerOptions.baseUrl`, relative to the file defining it.
    pub base_url: Option<String>,
    /// `compilerOptions.paths`, targets relative to `baseUrl`, or else to the file defining them.
    pub paths: Option<Vec<PathMapping>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeScriptConfigError {
    message: String,
}

impl fmt::Display for TypeScriptConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TypeScriptConfigError {}

/// Parses a `tsconfig.json`, which is JSON with comments and trailing commas.
pub fn parse_typescript_config(text: &str) -> Result<TypeScriptConfig, TypeScriptConfigError> {
    let value: Value = serde_json::from_str(&strip_trailing_commas(&strip_comments(text)))
        .map_err(|error| TypeScriptConfigError {
            message: error.to_string(),
        })?;
    let extends = match value.get("extends") {
        Some(Value::String(parent)) => vec![parent.clone()],
        Some(Value::Array(parents)) => parents
            .iter()
            .rev()
            .filter_map(|parent| parent.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let compiler_options = value.get("compilerOptions");
    let base_url = compiler_options
        .and_then(|options| options.get("baseUrl"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let paths = compiler_options
        .and_then(|options| options.get("paths"))
        .and_then(Value::as_object)
        .map(|paths| {
            paths
                .iter()
                .map(|(pattern, targets)| PathMapping {
                    pattern: pattern.clone(),
                    targets: targets
                        .as_array()
                        .map(|targets| {
                            targets
                                .iter()
                                .filter_map(|target| target.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        });
    Ok(TypeScriptConfig {
        extends,
        base_url,
        paths,
    })
}

/// Composes an `extends` chain into the aliases of its first file.
///
/// `chain` starts with the configuration itself and continues with what it
/// extends, nearest first; each entry pairs the file's path (relative to the
/// tree root) with its parsed contents. As in TypeScript, the nearest
/// `baseUrl` and the nearest `paths` win, and `baseUrl` alone also lets bare
/// specifiers resolve from it (`"*"`), falling back to packages.
pub fn path_aliases(chain: &[(String, TypeScriptConfig)]) -> Option<PathAliases> {
    let (leaf_path, _) = chain.first()?;
    let base_directory = chain.iter().find_map(|(path, config)| {
        config
            .base_url
            .as_deref()
            .and_then(|base_url| normalize(&join(parent_directory(path), [base_url])))
    });
    let mut mappings: Vec<PathMapping> = chain
        .iter()
        .find_map(|(path, config)| {
            let paths = config.paths.as_ref()?;
            let base = base_directory
                .clone()
                .unwrap_or_else(|| parent_directory(path).to_owned());
            Some(
                paths
                    .iter()
                    .map(|mapping| PathMapping {
                        pattern: mapping.pattern.clone(),
                        targets: mapping
                            .targets
                            .iter()
                            .filter_map(|target| normalize(&join(&base, [target.as_str()])))
                            .collect(),
                    })
                    .collect(),
            )
        })
        .unwrap_or_default();
    if let Some(base) = base_directory
        && !mappings.iter().any(|mapping| mapping.pattern == "*")
    {
        mappings.push(PathMapping {
            pattern: "*".to_owned(),
            targets: vec![join(&base, ["*"])],
        });
    }
    Some(PathAliases {
        directory: parent_directory(leaf_path).to_owned(),
        mappings,
    })
}

/// Aliases frameworks define without a configuration file saying so: the
/// prefix of their configuration file's name, and each pattern with its
/// target relative to the directory holding it.
///
/// SvelteKit writes `$lib` into a generated `.svelte-kit/tsconfig.json`,
/// which a fresh clone does not have yet; Docusaurus resolves `@site` itself.
const FRAMEWORK_ALIASES: [(&str, [(&str, &str); 2]); 2] = [
    (
        "svelte.config.",
        [("$lib", "src/lib"), ("$lib/*", "src/lib/*")],
    ),
    ("docusaurus.config.", [("@site", ""), ("@site/*", "*")]),
];

/// Adds the aliases of [`FRAMEWORK_ALIASES`] for every directory holding a
/// framework's configuration file, unless that directory's configuration
/// already maps the pattern.
pub(super) fn with_framework_defaults(
    aliases: &[PathAliases],
    known: impl IntoIterator<Item = impl AsRef<str>>,
) -> Vec<PathAliases> {
    let mut aliases = aliases.to_vec();
    let mut defaults: Vec<(String, &[(&str, &str)])> = known
        .into_iter()
        .filter_map(|path| {
            let path = path.as_ref();
            let file_name = path.rsplit('/').next().unwrap_or(path);
            FRAMEWORK_ALIASES
                .iter()
                .find(|(prefix, _)| file_name.starts_with(prefix))
                .map(|(_, patterns)| (parent_directory(path).to_owned(), patterns.as_slice()))
        })
        .collect();
    defaults.sort();
    defaults.dedup();
    for (directory, patterns) in defaults {
        let position = match aliases
            .iter()
            .position(|scope| scope.directory == directory)
        {
            Some(position) => position,
            None => {
                aliases.push(PathAliases {
                    directory: directory.clone(),
                    mappings: Vec::new(),
                });
                aliases.len() - 1
            }
        };
        for (pattern, target) in patterns {
            let mappings = &mut aliases[position].mappings;
            if !mappings.iter().any(|mapping| mapping.pattern == *pattern) {
                let target = match target.is_empty() {
                    true => directory.clone(),
                    false => join(&directory, [*target]),
                };
                mappings.push(PathMapping {
                    pattern: (*pattern).to_owned(),
                    targets: vec![target],
                });
            }
        }
    }
    aliases
}

/// The mapping a specifier matches and the text its `*` captures. Exact
/// patterns win; otherwise the longest prefix before `*`, as in TypeScript.
pub(super) fn best_mapping<'a, 'specifier>(
    mappings: &'a [PathMapping],
    specifier: &'specifier str,
) -> Option<(&'a PathMapping, &'specifier str)> {
    let mut best: Option<(usize, &PathMapping, &str)> = None;
    for mapping in mappings {
        let matched = match mapping.pattern.split_once('*') {
            None => (mapping.pattern == specifier).then_some((usize::MAX, "")),
            Some((prefix, suffix)) => specifier
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(suffix))
                .map(|captured| (prefix.len(), captured)),
        };
        if let Some((score, captured)) = matched
            && best.is_none_or(|(best_score, _, _)| score > best_score)
        {
            best = Some((score, mapping, captured));
        }
    }
    best.map(|(_, mapping, captured)| (mapping, captured))
}

/// Removes `//` and `/* */` comments outside strings.
fn strip_comments(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    let mut in_string = false;
    while let Some(character) = characters.next() {
        if in_string {
            output.push(character);
            match character {
                '\\' => output.extend(characters.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (character, characters.peek()) {
            ('"', _) => {
                in_string = true;
                output.push(character);
            }
            ('/', Some('/')) => {
                for skipped in characters.by_ref() {
                    if skipped == '\n' {
                        output.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                characters.next();
                let mut previous = '\0';
                for skipped in characters.by_ref() {
                    if previous == '*' && skipped == '/' {
                        break;
                    }
                    previous = skipped;
                }
                output.push(' ');
            }
            _ => output.push(character),
        }
    }
    output
}

/// Removes commas directly followed (ignoring whitespace) by `}` or `]`, outside strings.
fn strip_trailing_commas(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut output = String::with_capacity(text.len());
    let mut in_string = false;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if in_string {
            output.push(character);
            if character == '\\' {
                if let Some(&escaped) = characters.get(index + 1) {
                    output.push(escaped);
                }
                index += 1;
            } else if character == '"' {
                in_string = false;
            }
        } else if character == '"' {
            in_string = true;
            output.push(character);
        } else if character == ',' {
            let next = characters[index + 1..]
                .iter()
                .find(|following| !following.is_whitespace());
            if !matches!(next, Some('}') | Some(']')) {
                output.push(character);
            }
        } else {
            output.push(character);
        }
        index += 1;
    }
    output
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

    #[test]
    fn parses_tsconfig_with_comments_and_trailing_commas() {
        let config = parse_typescript_config(
            r#"{
                // line comment with "quotes"
                "extends": "./.svelte-kit/tsconfig.json",
                "compilerOptions": {
                    /* block */ "baseUrl": ".",
                    "paths": { "@/*": ["src/*",], "url": ["http://example.com/a//b"] },
                },
            }"#,
        )
        .expect("valid JSONC");
        assert_eq!(config.extends, ["./.svelte-kit/tsconfig.json"]);
        assert_eq!(config.base_url.as_deref(), Some("."));
        assert_eq!(
            config.paths,
            Some(vec![
                mapping("@/*", &["src/*"]),
                mapping("url", &["http://example.com/a//b"])
            ])
        );
        assert!(parse_typescript_config("{ not json").is_err());
    }

    #[test]
    fn extends_lists_are_nearest_first() {
        let config = parse_typescript_config(r#"{ "extends": ["./base.json", "./strict.json"] }"#)
            .expect("valid JSON");
        assert_eq!(config.extends, ["./strict.json", "./base.json"]);
    }

    #[test]
    fn sveltekit_generated_config_resolves_relative_to_itself() {
        let chain = [
            ("app/tsconfig.json".to_owned(), TypeScriptConfig::default()),
            (
                "app/.svelte-kit/tsconfig.json".to_owned(),
                TypeScriptConfig {
                    paths: Some(vec![
                        mapping("$lib", &["../src/lib"]),
                        mapping("$lib/*", &["../src/lib/*"]),
                    ]),
                    ..TypeScriptConfig::default()
                },
            ),
        ];
        assert_eq!(
            path_aliases(&chain),
            Some(PathAliases {
                directory: "app".to_owned(),
                mappings: vec![
                    mapping("$lib", &["app/src/lib"]),
                    mapping("$lib/*", &["app/src/lib/*"])
                ],
            })
        );
    }

    #[test]
    fn base_url_anchors_paths_and_bare_specifiers() {
        let chain = [(
            "tsconfig.json".to_owned(),
            TypeScriptConfig {
                base_url: Some("./src".to_owned()),
                paths: Some(vec![
                    mapping("@app/*", &["app/*"]),
                    mapping("escape", &["../../x"]),
                ]),
                ..TypeScriptConfig::default()
            },
        )];
        assert_eq!(
            path_aliases(&chain).map(|aliases| aliases.mappings),
            Some(vec![
                mapping("@app/*", &["src/app/*"]),
                mapping("escape", &[]),
                mapping("*", &["src/*"]),
            ])
        );
    }

    #[test]
    fn docusaurus_aliases_the_site_directory() {
        let aliases = with_framework_defaults(&[], ["dev-docs/docusaurus.config.js"]);
        assert_eq!(
            aliases,
            [PathAliases {
                directory: "dev-docs".to_owned(),
                mappings: vec![
                    mapping("@site", &["dev-docs"]),
                    mapping("@site/*", &["dev-docs/*"])
                ],
            }]
        );
    }

    #[test]
    fn sveltekit_defaults_fill_only_missing_patterns() {
        let configured = [PathAliases {
            directory: String::new(),
            mappings: vec![mapping("$lib", &["custom"])],
        }];
        let aliases = with_framework_defaults(
            &configured,
            ["svelte.config.js", "web/svelte.config.ts", "src/a.ts"],
        );
        assert_eq!(
            aliases,
            [
                PathAliases {
                    directory: String::new(),
                    mappings: vec![
                        mapping("$lib", &["custom"]),
                        mapping("$lib/*", &["src/lib/*"])
                    ],
                },
                PathAliases {
                    directory: "web".to_owned(),
                    mappings: vec![
                        mapping("$lib", &["web/src/lib"]),
                        mapping("$lib/*", &["web/src/lib/*"])
                    ],
                },
            ]
        );
    }

    #[test]
    fn exact_patterns_win_then_longest_prefix() {
        let mappings = [
            mapping("*", &["src/*"]),
            mapping("@/*", &["src/*"]),
            mapping("@/components/*", &["ui/*"]),
            mapping("$lib", &["src/lib"]),
            mapping("$lib/*", &["src/lib/*"]),
        ];
        let matched = |specifier| {
            best_mapping(&mappings, specifier)
                .map(|(mapping, captured)| (mapping.pattern.as_str(), captured))
        };
        assert_eq!(
            matched("@/components/Button"),
            Some(("@/components/*", "Button"))
        );
        assert_eq!(matched("@/util"), Some(("@/*", "util")));
        assert_eq!(matched("$lib"), Some(("$lib", "")));
        assert_eq!(matched("$lib/stores/game"), Some(("$lib/*", "stores/game")));
        assert_eq!(matched("react"), Some(("*", "react")));
        assert_eq!(best_mapping(&mappings[1..], "react"), None);
    }
}
