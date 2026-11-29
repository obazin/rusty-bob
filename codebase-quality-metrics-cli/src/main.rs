//! Thin I/O shell around the `codebase-quality-metrics` library: walks a
//! directory or reads a git log, calls the pure functions, prints JSON.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use codebase_quality_metrics::commits::{
    self, ChangeFilter, GIT_LOG_COMMAND, change_frequency, change_matrix, co_change_graph,
    filter_changes,
};
use codebase_quality_metrics::{
    FileAnalysis, Language, PathAliases, Resolution, ResolutionOptions, TypeScriptConfig,
    analyze_file, create_report, dependency_graph, parse_typescript_config, path_aliases,
    resolve_dependencies,
};
use ignore::WalkBuilder;
use serde::Serialize;

#[derive(Parser)]
#[command(
    version,
    about = "Coupling and change-history metrics for a codebase, printed as JSON"
)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Per-file imports, declared types and type usages, before resolution.
    Analyses { directory: PathBuf },
    /// File-to-file dependencies of Java, JavaScript, TypeScript, Python and
    /// Rust files, with external and unresolved imports.
    Dependencies { directory: PathBuf },
    /// Rank files by incoming/outgoing dependencies, with statistics, cycles
    /// and external packages.
    Report { directory: PathBuf },
    /// File dependency graph nodes and edges, with coupling flags and layout positions.
    Graph {
        directory: PathBuf,
        /// Seed for the starting positions of the layout.
        #[arg(long, default_value_t = 0)]
        seed: u64,
    },
    /// Change frequency, change matrix and co-change graph from a git log.
    #[command(after_help = format!("Produce the input with:\n  {GIT_LOG_COMMAND} > log.txt"))]
    Commits {
        /// Output of the git log command below, or `-` for standard input.
        log: PathBuf,
        /// Number of most changed files kept in the change matrix.
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Seed for the starting positions of the layout.
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Keep assets, lock files and configuration instead of filtering them out.
        #[arg(long)]
        keep_all_files: bool,
    },
}

#[derive(Serialize)]
struct CommitHistory {
    change_frequency: Vec<commits::FileFrequency>,
    change_matrix: commits::ChangeMatrix,
    co_change_graph: commits::CoChangeGraph,
}

fn main() -> Result<()> {
    match Arguments::parse().command {
        Command::Analyses { directory } => print_json(&scan_directory(&directory)?.analyses),
        Command::Dependencies { directory } => print_json(&resolve_directory(&directory)?),
        Command::Report { directory } => {
            print_json(&create_report(&resolve_directory(&directory)?))
        }
        Command::Graph { directory, seed } => print_json(&dependency_graph(
            &resolve_directory(&directory)?.dependencies,
            seed,
        )),
        Command::Commits {
            log,
            top,
            seed,
            keep_all_files,
        } => {
            let mut changes = commits::parse_git_log(&read_log(&log)?);
            if !keep_all_files {
                changes = filter_changes(&changes, &ChangeFilter::default());
            }
            print_json(&CommitHistory {
                change_frequency: change_frequency(&changes),
                change_matrix: change_matrix(&changes, top),
                co_change_graph: co_change_graph(&changes, seed),
            })
        }
    }
}

/// Every file under `directory` (hidden and git-ignored paths skipped), and
/// the analyses of those in a supported language. Paths are relative to `directory`.
struct ScannedDirectory {
    paths: Vec<String>,
    analyses: Vec<FileAnalysis>,
}

fn resolve_directory(directory: &Path) -> Result<Resolution> {
    let scanned = scan_directory(directory)?;
    let options = ResolutionOptions {
        path_aliases: load_path_aliases(directory, &scanned.paths),
    };
    Ok(resolve_dependencies(
        &scanned.analyses,
        &scanned.paths,
        &options,
    ))
}

/// Aliases from every `tsconfig*.json` and `jsconfig.json` of the tree, one
/// set per directory (`tsconfig.json` first when a directory has several).
fn load_path_aliases(directory: &Path, paths: &[String]) -> Vec<PathAliases> {
    let mut configurations: Vec<&String> = paths
        .iter()
        .filter(|path| {
            let file_name = path.rsplit('/').next().unwrap_or(path);
            file_name == "jsconfig.json"
                || (file_name.starts_with("tsconfig") && file_name.ends_with(".json"))
        })
        .collect();
    configurations.sort_by_key(|path| {
        let (parent, file_name) = path.rsplit_once('/').unwrap_or(("", path));
        (
            parent.to_owned(),
            file_name != "tsconfig.json",
            file_name.to_owned(),
        )
    });

    let mut all_aliases: Vec<PathAliases> = Vec::new();
    for configuration in configurations {
        let mut chain = Vec::new();
        load_configuration_chain(directory, configuration, &mut chain, &mut HashSet::new());
        let Some(aliases) = path_aliases(&chain) else {
            continue;
        };
        match all_aliases
            .iter_mut()
            .find(|existing| existing.directory == aliases.directory)
        {
            Some(existing) => {
                for mapping in aliases.mappings {
                    if !existing
                        .mappings
                        .iter()
                        .any(|known| known.pattern == mapping.pattern)
                    {
                        existing.mappings.push(mapping);
                    }
                }
            }
            None => all_aliases.push(aliases),
        }
    }
    all_aliases
}

/// Reads `configuration` and, depth first, the files it `extends`, nearest
/// first. Files are read from disk even when hidden or git-ignored (SvelteKit
/// extends a generated `.svelte-kit/tsconfig.json`). Package presets
/// (`"extends": "@tsconfig/svelte"`) are not followed.
fn load_configuration_chain(
    root: &Path,
    configuration: &str,
    chain: &mut Vec<(String, TypeScriptConfig)>,
    visited: &mut HashSet<String>,
) {
    if !visited.insert(configuration.to_owned()) {
        return;
    }
    let path = root.join(configuration);
    let parsed = match fs::read_to_string(&path) {
        Ok(text) => parse_typescript_config(&text),
        Err(error) => {
            eprintln!("warning: skipping {}: {error}", path.display());
            return;
        }
    };
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("warning: skipping {}: {error}", path.display());
            return;
        }
    };
    let parents = parsed.extends.clone();
    chain.push((configuration.to_owned(), parsed));
    let directory = configuration
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent);
    for parent in parents {
        if !(parent.starts_with("./") || parent.starts_with("../")) {
            continue;
        }
        let Some(joined) = normalize_relative(&format!("{directory}/{parent}")) else {
            eprintln!("warning: {configuration} extends {parent}, outside the analysed directory");
            continue;
        };
        let candidates = [joined.clone(), format!("{joined}.json")];
        match candidates
            .into_iter()
            .find(|candidate| root.join(candidate).is_file())
        {
            Some(found) => load_configuration_chain(root, &found, chain, visited),
            None => eprintln!("warning: {configuration} extends {parent}, which was not found"),
        }
    }
}

/// Resolves `.` and `..` in a `/`-separated relative path; `None` above the root.
fn normalize_relative(path: &str) -> Option<String> {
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

fn scan_directory(directory: &Path) -> Result<ScannedDirectory> {
    if !directory.is_dir() {
        bail!("{} is not a directory", directory.display());
    }
    let mut scanned = ScannedDirectory {
        paths: Vec::new(),
        analyses: Vec::new(),
    };
    for entry in WalkBuilder::new(directory)
        .sort_by_file_name(Ord::cmp)
        .build()
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!("warning: {error}");
                continue;
            }
        };
        if !entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file())
        {
            continue;
        }
        let path = entry.path();
        let relative_path = relative_path(directory, path);
        if let Some(language) = Language::from_path(path) {
            match fs::read(path) {
                Ok(source_code) => {
                    scanned
                        .analyses
                        .push(analyze_file(language, &source_code, &relative_path))
                }
                Err(error) => eprintln!("warning: skipping {}: {error}", path.display()),
            }
        }
        scanned.paths.push(relative_path);
    }
    Ok(scanned)
}

/// `path` relative to `directory`, with `/` separators on every platform.
fn relative_path(directory: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(directory).unwrap_or(path);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn read_log(log: &Path) -> Result<String> {
    if log == Path::new("-") {
        let mut contents = String::new();
        io::stdin()
            .read_to_string(&mut contents)
            .context("reading git log from standard input")?;
        return Ok(contents);
    }
    fs::read_to_string(log).with_context(|| format!("reading git log from {}", log.display()))
}

fn print_json(value: &impl Serialize) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, value).context("writing JSON")?;
    writeln!(output).context("writing JSON")?;
    Ok(())
}
