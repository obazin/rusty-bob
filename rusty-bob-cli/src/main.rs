//! Thin I/O shell around the `rusty-bob` library: walks a
//! directory or reads a git log, calls the pure functions, prints JSON or
//! writes the HTML graph report.

mod html_report;

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ignore::WalkBuilder;
use rusty_bob::commits::{
    self, ChangeFilter, GIT_LOG_COMMAND, change_frequency, change_matrix, co_change_graph,
    filter_changes, keep_existing,
};
use rusty_bob::{
    ExternalNodeKind, FileAnalysis, InsightOptions, Language, PathAliases, Resolution,
    ResolutionOptions, TypeScriptConfig, analyze_file, component_graph, create_report,
    dependency_graph, external_graph, insights, parse_cargo_manifest, parse_package_json,
    parse_typescript_config, path_aliases, resolve_dependencies,
};
use serde::Serialize;

/// The repository README, whose `cli-help` section `--help` prints.
const README: &str = include_str!("../../README.md");
const HELP_START_MARKER: &str = "<!-- cli-help:start";
const HELP_END_MARKER: &str = "<!-- cli-help:end";

/// Width the README section is wrapped to: narrow enough for any terminal,
/// so clap never re-wraps it and loses the indentation of list items.
const HELP_WIDTH: usize = 80;

enum HelpLine {
    Heading(String),
    Text(String),
}

/// The README section between the `cli-help` markers as plain text:
/// `## Heading` becomes a heading, Markdown emphasis and code marks go, and
/// paragraphs and list items are wrapped with list continuations indented.
fn readme_help_lines() -> Vec<HelpLine> {
    let section = README
        .split_once(HELP_START_MARKER)
        .and_then(|(_, rest)| rest.split_once("-->"))
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split_once(HELP_END_MARKER))
        .map(|(section, _)| section)
        .unwrap_or_default();
    let mut lines: Vec<HelpLine> = Vec::new();
    for line in section.trim().lines() {
        let line = line.replace("**", "").replace('`', "");
        if let Some(heading) = line.strip_prefix("## ") {
            lines.push(HelpLine::Heading(format!("{heading}:")));
            continue;
        }
        if line.trim().is_empty() {
            if !matches!(lines.last(), Some(HelpLine::Text(previous)) if previous.is_empty()) {
                lines.push(HelpLine::Text(String::new()));
            }
            continue;
        }
        let indentation = line.len() - line.trim_start().len();
        let continuation = if line.trim_start().starts_with("- ") {
            indentation + 2
        } else {
            indentation
        };
        lines.extend(wrap(&line, continuation).into_iter().map(HelpLine::Text));
    }
    lines
}

/// Greedy word wrap to [`HELP_WIDTH`], continuation lines indented by `continuation`.
fn wrap(line: &str, continuation: usize) -> Vec<String> {
    let indentation = line.len() - line.trim_start().len();
    let mut wrapped = Vec::new();
    let mut current = line[..indentation].to_owned();
    let mut current_width = indentation;
    let mut empty = true;
    for word in line.split_whitespace() {
        let word_width = word.chars().count();
        if !empty && current_width + 1 + word_width > HELP_WIDTH {
            wrapped.push(std::mem::replace(&mut current, " ".repeat(continuation)));
            current_width = continuation;
            empty = true;
        }
        if !empty {
            current.push(' ');
            current_width += 1;
        }
        current.push_str(word);
        current_width += word_width;
        empty = false;
    }
    wrapped.push(current);
    wrapped
}

/// [`readme_help_lines`] with headings styled like clap's own (`Commands:`).
fn readme_help() -> String {
    let header = clap::builder::Styles::styled().get_header().to_owned();
    readme_help_lines()
        .into_iter()
        .map(|line| match line {
            HelpLine::Heading(heading) => format!("{header}{heading}{header:#}"),
            HelpLine::Text(text) => text,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Parser)]
#[command(
    version,
    about = "Coupling and change-history metrics for a codebase, printed as JSON",
    after_long_help = readme_help()
)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Per-file imports, declarations, type usages, function complexity and
    /// signature typing, before resolution.
    Analyses { directory: PathBuf },
    /// File-to-file dependencies of Java, JavaScript, TypeScript, Python,
    /// Rust, Svelte and HTML files, with external and unresolved imports.
    Dependencies { directory: PathBuf },
    /// Rank files by incoming/outgoing dependencies, with statistics, tightly
    /// coupled groups and external packages, rank functions and files by
    /// cyclomatic and cognitive complexity, and files by weak typing × dependents.
    Report {
        directory: PathBuf,
        /// Number of functions and files listed in each complexity and typing ranking.
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// File dependency graph nodes and edges, with coupling flags and layout positions.
    Graph {
        directory: PathBuf,
        /// Seed for the starting positions of the layout.
        #[arg(long, default_value_t = 0)]
        seed: u64,
    },
    /// Interactive HTML report of the file dependency graph, of the external
    /// packages each file imports and of the UI components each file
    /// renders, by atomic design layer, as one self-contained page.
    GraphHtml {
        directory: PathBuf,
        /// File the report is written to.
        #[arg(long, short)]
        output: PathBuf,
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
        /// Keep only files that still exist in this directory, dropping deleted
        /// and renamed-away paths. The log's paths must be relative to it.
        #[arg(long)]
        repository: Option<PathBuf>,
    },
    /// Hotspots (depended on and frequently changed), complexity hotspots
    /// (complex and frequently changed), typing hotspots (weakly typed,
    /// depended on and frequently changed) and hidden coupling (changed
    /// together without depending on each other), from the source files of a
    /// directory and its git history.
    Insights {
        directory: PathBuf,
        /// A git log to use instead of running git in the directory; `-` for standard input.
        #[arg(long)]
        log: Option<PathBuf>,
        /// Number of entries listed in each hotspot ranking and in hidden couplings.
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Pairs changed together in fewer commits are not reported.
        #[arg(long, default_value_t = InsightOptions::default().minimum_co_changes)]
        minimum_co_changes: usize,
        /// Commits listing more files are ignored when counting co-changes.
        #[arg(long, default_value_t = InsightOptions::default().maximum_files_per_commit)]
        maximum_files_per_commit: usize,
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
        Command::Report { directory, top } => {
            let scanned = scan_directory(&directory)?;
            let resolution = resolve_scanned(&directory, &scanned);
            let mut report = create_report(&resolution, &scanned.analyses);
            report
                .complexity
                .functions_by_cyclomatic_complexity
                .truncate(top);
            report
                .complexity
                .functions_by_cognitive_complexity
                .truncate(top);
            report.complexity.files_by_complexity.truncate(top);
            report.typing.files_by_penalty.truncate(top);
            report.components.rendered.truncate(top);
            report.components.single_use.truncate(top);
            report.components.unrendered.truncate(top);
            report.components.external.truncate(top);
            report.duplication.groups.truncate(top);
            print_json(&report)
        }
        Command::Graph { directory, seed } => print_json(&dependency_graph(
            &resolve_directory(&directory)?.dependencies,
            seed,
        )),
        Command::GraphHtml {
            directory,
            output,
            seed,
        } => write_graph_report(&directory, &output, seed),
        Command::Commits {
            log,
            top,
            seed,
            keep_all_files,
            repository,
        } => {
            let mut changes = commits::parse_git_log(&read_log(&log)?);
            if !keep_all_files {
                changes = filter_changes(&changes, &ChangeFilter::default());
            }
            if let Some(repository) = repository {
                let existing = scan_directory(&repository)?.paths;
                changes = keep_existing(&changes, existing.iter().map(String::as_str));
            }
            print_json(&CommitHistory {
                change_frequency: change_frequency(&changes),
                change_matrix: change_matrix(&changes, top),
                co_change_graph: co_change_graph(&changes, seed),
            })
        }
        Command::Insights {
            directory,
            log,
            top,
            minimum_co_changes,
            maximum_files_per_commit,
        } => {
            let scanned = scan_directory(&directory)?;
            let resolution = resolve_scanned(&directory, &scanned);
            let log = match log {
                Some(log) => read_log(&log)?,
                None => git_log(&directory)?,
            };
            let options = InsightOptions {
                minimum_co_changes,
                maximum_files_per_commit,
            };
            let mut insights = insights(
                &resolution,
                &scanned.analyses,
                &commits::parse_git_log(&log),
                &options,
            );
            insights.hotspots.truncate(top);
            insights.complexity_hotspots.truncate(top);
            insights.worst_function_hotspots.truncate(top);
            insights.typing_hotspots.truncate(top);
            insights.hidden_couplings.truncate(top);
            print_json(&insights)
        }
    }
}

/// Writes the HTML report of `directory` to `output`, named after the directory.
fn write_graph_report(directory: &Path, output: &Path, seed: u64) -> Result<()> {
    let scanned = scan_directory(directory)?;
    let resolution = resolve_scanned(directory, &scanned);
    let internal = dependency_graph(&resolution.dependencies, seed);
    let external = external_graph(&resolution.external_imports, seed);
    let components = component_graph(&resolution, &scanned.analyses);
    let title = fs::canonicalize(directory)
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| directory.display().to_string());
    fs::write(
        output,
        html_report::render(&title, &internal, &external, &components),
    )
    .with_context(|| format!("writing {}", output.display()))?;
    let package_count = external
        .nodes
        .iter()
        .filter(|node| node.kind == ExternalNodeKind::Package)
        .count();
    eprintln!(
        "wrote {}: {} files and {} dependencies, {package_count} external packages, {} component files",
        output.display(),
        internal.nodes.len(),
        internal.edges.len(),
        components.nodes.len(),
    );
    Ok(())
}

/// The history of `directory`, with paths relative to it (`--relative`), so
/// they match the analysed paths even in a subdirectory of the repository.
fn git_log(directory: &Path) -> Result<String> {
    let output = process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "core.quotePath=false",
            "log",
            "--relative",
            "--name-only",
            "--pretty=format:commit %H",
        ])
        .output()
        .context("running git")?;
    if !output.status.success() {
        bail!(
            "git log failed in {}: {}\npass --log with the output of: {GIT_LOG_COMMAND}",
            directory.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Every file under `directory` (hidden and git-ignored paths skipped), and
/// the analyses of those in a supported language. Paths are relative to `directory`.
struct ScannedDirectory {
    paths: Vec<String>,
    analyses: Vec<FileAnalysis>,
}

fn resolve_directory(directory: &Path) -> Result<Resolution> {
    let scanned = scan_directory(directory)?;
    Ok(resolve_scanned(directory, &scanned))
}

fn resolve_scanned(directory: &Path, scanned: &ScannedDirectory) -> Resolution {
    let options = ResolutionOptions {
        path_aliases: load_path_aliases(directory, &scanned.paths),
        node_packages: load_manifests(
            directory,
            &scanned.paths,
            "package.json",
            parse_package_json,
        ),
        cargo_packages: load_manifests(
            directory,
            &scanned.paths,
            "Cargo.toml",
            parse_cargo_manifest,
        ),
    };
    resolve_dependencies(&scanned.analyses, &scanned.paths, &options)
}

/// The package of every manifest called `file_name` in the tree, such as
/// `Cargo.toml` or `package.json`; `parse` gives `None` for manifests that
/// declare no package (a virtual workspace, an unnamed monorepo root).
fn load_manifests<Package, Error: std::fmt::Display>(
    directory: &Path,
    paths: &[String],
    file_name: &str,
    parse: impl Fn(&str, &str) -> Result<Option<Package>, Error>,
) -> Vec<Package> {
    paths
        .iter()
        .filter(|path| path.rsplit('/').next() == Some(file_name))
        .filter_map(|path| {
            let manifest = directory.join(path);
            let parsed = fs::read_to_string(&manifest)
                .map_err(|error| error.to_string())
                .and_then(|text| parse(path, &text).map_err(|error| error.to_string()));
            match parsed {
                Ok(package) => package,
                Err(error) => {
                    eprintln!("warning: skipping {}: {error}", manifest.display());
                    None
                }
            }
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    fn plain_help() -> String {
        readme_help_lines()
            .into_iter()
            .map(|line| match line {
                HelpLine::Heading(text) | HelpLine::Text(text) => text,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn help_shows_the_readme_section_as_plain_text() {
        let help = plain_help();
        assert!(help.starts_with("What it measures:"));
        assert!(help.contains("\nReading the results:\n"));
        assert!(help.contains("\nHow imports are resolved:\n"));
        assert!(!help.contains("**") && !help.contains('`') && !help.contains("<!--"));
        assert!(!help.contains("\n\n\n"));
        assert!(help.lines().all(|line| line.chars().count() <= HELP_WIDTH));
    }

    #[test]
    fn list_continuations_are_indented() {
        assert_eq!(
            wrap(&format!("  - {}", "word ".repeat(30)), 4),
            [
                format!("  - {}", ["word"; 15].join(" ")),
                format!("    {}", ["word"; 15].join(" ")),
            ]
        );
    }

    #[test]
    fn long_help_includes_it_and_short_help_does_not() {
        Arguments::command().debug_assert();
        let long_help = Arguments::command().render_long_help().to_string();
        assert!(long_help.contains("Reading the results:"));
        let short_help = Arguments::command().render_help().to_string();
        assert!(!short_help.contains("Reading the results:"));
    }
}
